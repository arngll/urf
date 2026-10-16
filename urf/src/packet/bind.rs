// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::ReceiverStream;

use super::{ClientPid, Error, Handle};
use crate::types::{port, station};

const UP: usize = 8;
const RECEIVED: usize = 64;
const WAIT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ui {
    pub source: station::Id,
    pub destination: station::Id,
    pub via: Vec<(station::Id, bool)>,
    pub pid: u8,
    pub info: Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    Ui { port: port::Name, at: Option<jiff::Timestamp>, ui: Ui },
    Dropped(u64),
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<()>>>>;
type Up = Arc<Mutex<Option<mpsc::Sender<v1::DatagramUp>>>>;

pub struct Bind {
    sender: Sender,
    received: mpsc::Receiver<Received>,
    _task: tokio::task::JoinHandle<()>,
}

#[derive(Clone)]
pub struct Sender {
    up: Up,
    pending: Pending,
    next: Arc<AtomicU64>,
}

struct Binding {
    handle: Handle,
    request: v1::BindRequest,
    port: port::Name,
    pids: Vec<u32>,
    up: Up,
    pending: Pending,
    received: mpsc::Sender<Received>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Bind {
    pub(super) async fn open(
        handle: Handle,
        port: port::Name,
        address: station::Id,
        pids: Vec<u8>,
    ) -> Result<Self, Error> {
        let request = v1::BindRequest {
            port: port.to_string(),
            protocol: Some(v1::bind_request::Protocol::Ax25(address.into())),
        };
        let up: Up = Arc::default();
        let pending: Pending = Arc::default();
        let (received, receiving) = mpsc::channel(RECEIVED);
        let binding = Binding {
            handle,
            request,
            port,
            pids: pids.into_iter().map(u32::from).collect(),
            up: up.clone(),
            pending: pending.clone(),
            received,
        };
        let bind = binding.bind().await?;
        let events = binding.open(bind.clone()).await?;
        let task = tokio::spawn(binding.run(bind, events));
        let sender = Sender { up, pending, next: Arc::new(AtomicU64::new(1)) };
        Ok(Self { sender, received: receiving, _task: task })
    }

    pub fn sender(&self) -> Sender {
        self.sender.clone()
    }

    pub async fn send_ui(
        &self,
        destination: station::Id,
        via: &[station::Id],
        pid: ClientPid,
        info: Bytes,
    ) -> Result<(), Error> {
        self.sender.send_ui(destination, via, pid, info).await
    }

    pub async fn send_raw(&self, frame: v1::ax25::Frame) -> Result<(), Error> {
        self.sender.send(v1::datagram_send::Message::Raw(frame)).await
    }

    pub async fn recv(&mut self) -> Option<Received> {
        self.received.recv().await
    }
}

impl Sender {
    pub async fn send_ui(
        &self,
        destination: station::Id,
        via: &[station::Id],
        pid: ClientPid,
        info: Bytes,
    ) -> Result<(), Error> {
        let ui = v1::ax25::UiFrame {
            source: None,
            destination: Some(destination.into()),
            via: via
                .iter()
                .map(|&hop| v1::ax25::Digipeater { address: Some(hop.into()), repeated: false })
                .collect(),
            pid: u32::from(pid),
            command: true,
            poll: false,
            info: info.to_vec(),
        };
        self.send(v1::datagram_send::Message::Ui(ui)).await
    }

    async fn send(&self, message: v1::datagram_send::Message) -> Result<(), Error> {
        let sequence = self.next.fetch_add(1, Ordering::Relaxed);
        let (sent, heard) = oneshot::channel();
        lock(&self.pending).insert(sequence, sent);
        let up = lock(&self.up).clone();
        let gone = || Error::Status(tonic::Status::unavailable("the bind is not open"));
        let up = up.ok_or_else(gone)?;
        let send = v1::DatagramSend { sequence, message: Some(message) };
        up.send(v1::DatagramUp { message: Some(v1::datagram_up::Message::Send(send)) })
            .await
            .map_err(|_| gone())?;
        heard.await.map_err(|_| gone())
    }
}

impl Drop for Bind {
    fn drop(&mut self) {
        self._task.abort();
    }
}

impl Binding {
    async fn bind(&self) -> Result<v1::Bind, Error> {
        let request = self.request.clone();
        let reply = self
            .handle
            .retrying(|mut client| {
                let request = request.clone();
                async move { client.bind(request).await.map(tonic::Response::into_inner) }
            })
            .await?;
        Ok(reply.bind.unwrap_or_default())
    }

    async fn open(&self, bind: v1::Bind) -> Result<tonic::Streaming<v1::DatagramEvent>, Error> {
        let (tx, rx) = mpsc::channel(UP);
        let filter = v1::ax25::ReceiveFilter { destination: None, pids: self.pids.clone() };
        let open = v1::DatagramOpen {
            bind: Some(bind),
            filter: Some(v1::datagram_open::Filter::Ax25(filter)),
        };
        let _ =
            tx.send(v1::DatagramUp { message: Some(v1::datagram_up::Message::Open(open)) }).await;
        let events = self.handle.packet().datagram(ReceiverStream::new(rx)).await?.into_inner();
        *lock(&self.up) = Some(tx);
        Ok(events)
    }

    async fn run(self, mut bind: v1::Bind, mut events: tonic::Streaming<v1::DatagramEvent>) {
        let mut generation = self.handle.generation();
        loop {
            while let Ok(Some(event)) = events.message().await {
                if !self.dispatch(event).await {
                    return;
                }
            }
            *lock(&self.up) = None;
            lock(&self.pending).clear();
            let Some(again) = self.reopen(bind, generation).await else {
                return;
            };
            (bind, events, generation) = again;
        }
    }

    async fn reopen(
        &self,
        mut bind: v1::Bind,
        mut generation: u64,
    ) -> Option<(v1::Bind, tonic::Streaming<v1::DatagramEvent>, u64)> {
        loop {
            tokio::time::sleep(WAIT).await;
            if self.received.is_closed() {
                return None;
            }
            if self.handle.generation() != generation {
                let Ok(again) = self.bind().await else {
                    continue;
                };
                (bind, generation) = (again, self.handle.generation());
            }
            if let Ok(events) = self.open(bind.clone()).await {
                return Some((bind, events, generation));
            }
            let _ = self.handle.reregister().await;
        }
    }

    async fn dispatch(&self, event: v1::DatagramEvent) -> bool {
        use v1::datagram_event::Event;
        match event.event {
            Some(Event::Sent(sent)) => {
                if let Some(waiting) = lock(&self.pending).remove(&sent.sequence) {
                    let _ = waiting.send(());
                }
                true
            }
            Some(Event::Received(received)) => match self.ui(&received) {
                Some(ui) => self.received.send(ui).await.is_ok(),
                None => true,
            },
            Some(Event::Dropped(dropped)) => {
                self.received.send(Received::Dropped(dropped.count)).await.is_ok()
            }
            Some(Event::Opened(_)) | None => true,
        }
    }

    fn ui(&self, received: &v1::Received) -> Option<Received> {
        let Some(v1::received::Protocol::Ax25(frame)) = &received.protocol else {
            return None;
        };
        let ui = match ui_of(frame) {
            Ok(ui) => ui,
            Err(why) => {
                log::warn!("a UI frame received cannot be named: {why}");
                return None;
            }
        };
        let at =
            received.at.as_ref().and_then(|at| jiff::Timestamp::new(at.seconds, at.nanos).ok());
        Some(Received::Ui { port: self.port.clone(), at, ui })
    }
}

fn ui_of(frame: &v1::ax25::UiFrame) -> Result<Ui, super::Malformed> {
    let id = |address: Option<&v1::ax25::Address>| {
        station::Id::try_from(address.ok_or_else(|| super::Malformed::absent("address"))?)
    };
    Ok(Ui {
        source: id(frame.source.as_ref())?,
        destination: id(frame.destination.as_ref())?,
        via: frame
            .via
            .iter()
            .map(|hop| Ok((id(hop.address.as_ref())?, hop.repeated)))
            .collect::<Result<_, super::Malformed>>()?,
        pid: u8::try_from(frame.pid).unwrap_or(0),
        info: Bytes::copy_from_slice(&frame.info),
    })
}
