// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use packet_api::v0 as v1;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::ReceiverStream;

use super::{ClientPid, Error, Handle};
use crate::types::{arngll, port, station};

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
pub enum Relay {
    Toward(arngll::Address),
    From(arngll::Address),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datagram {
    pub source: arngll::Address,
    pub destination: arngll::Address,
    pub relay: Option<Relay>,
    pub payload: Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    Ui { port: port::Name, at: Option<jiff::Timestamp>, ui: Ui },
    Arngll { port: port::Name, at: Option<jiff::Timestamp>, datagram: Datagram },
    Dropped(u64),
}

#[derive(Debug, Clone)]
pub enum Bound {
    Ax25 { address: station::Id, pids: Vec<u8> },
    Arngll(arngll::Address),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    Ax25,
    Arngll { acknowledged: bool, tries: u32 },
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Sent, Error>>>>>;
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
    filter: v1::datagram_open::Filter,
    up: Up,
    pending: Pending,
    received: mpsc::Sender<Received>,
}

fn gone() -> Error {
    Error::Status(tonic::Status::unavailable("the bind is not open"))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Bind {
    pub(super) async fn open(
        handle: Handle,
        port: port::Name,
        bound: Bound,
    ) -> Result<Self, Error> {
        let (protocol, filter) = match bound {
            Bound::Ax25 { address, pids } => (
                v1::bind_request::Protocol::Ax25(address.into()),
                v1::datagram_open::Filter::Ax25(v1::ax25::ReceiveFilter {
                    destination: None,
                    pids: pids.into_iter().map(u32::from).collect(),
                }),
            ),
            Bound::Arngll(address) => (
                v1::bind_request::Protocol::Arngll(address.into()),
                v1::datagram_open::Filter::Arngll(v1::arngll::ReceiveFilter { destination: None }),
            ),
        };
        let request = v1::BindRequest { port: port.to_string(), protocol: Some(protocol) };
        let up: Up = Arc::default();
        let pending: Pending = Arc::default();
        let (received, receiving) = mpsc::channel(RECEIVED);
        let binding = Binding {
            handle,
            request,
            port,
            filter,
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
    ) -> Result<Sent, Error> {
        self.sender.send_ui(destination, via, pid, info).await
    }

    pub async fn send_arngll(
        &self,
        destination: arngll::Address,
        relay: Option<arngll::Address>,
        acknowledge: Option<bool>,
        payload: Bytes,
    ) -> Result<Sent, Error> {
        let send = v1::arngll::Send {
            destination: Some(destination.into()),
            relay: relay.map(Into::into),
            acknowledge,
            payload: payload.to_vec(),
        };
        self.sender.send(v1::datagram_send::Message::Arngll(send)).await
    }

    pub async fn send_raw(&self, frame: v1::ax25::Frame) -> Result<Sent, Error> {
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
    ) -> Result<Sent, Error> {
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

    async fn send(&self, message: v1::datagram_send::Message) -> Result<Sent, Error> {
        let sequence = self.next.fetch_add(1, Ordering::Relaxed);
        let (sent, heard) = oneshot::channel();
        lock(&self.pending).insert(sequence, sent);
        let up = lock(&self.up).clone();
        let up = up.ok_or_else(gone)?;
        let send = v1::DatagramSend { sequence, message: Some(message) };
        up.send(v1::DatagramUp { message: Some(v1::datagram_up::Message::Send(send)) })
            .await
            .map_err(|_| gone())?;
        heard.await.unwrap_or_else(|_| Err(gone()))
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
        let open = v1::DatagramOpen { bind: Some(bind), filter: Some(self.filter.clone()) };
        let _ =
            tx.send(v1::DatagramUp { message: Some(v1::datagram_up::Message::Open(open)) }).await;
        let events = self.handle.packet().datagram(ReceiverStream::new(rx)).await?.into_inner();
        *lock(&self.up) = Some(tx);
        Ok(events)
    }

    async fn run(self, mut bind: v1::Bind, mut events: tonic::Streaming<v1::DatagramEvent>) {
        let mut generation = self.handle.generation();
        loop {
            let ended = loop {
                match events.message().await {
                    Ok(Some(event)) => {
                        if !self.dispatch(event).await {
                            return;
                        }
                    }
                    Ok(None) => break None,
                    Err(status) => break Some(status),
                }
            };
            *lock(&self.up) = None;
            for (_, waiting) in lock(&self.pending).drain() {
                let _ = waiting.send(Err(ended.clone().map_or_else(gone, Error::Status)));
            }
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
                    let _ = waiting.send(sent_of(&sent).map_err(Error::Malformed));
                }
                true
            }
            Some(Event::Received(received)) => match self.heard(&received) {
                Some(ui) => self.received.send(ui).await.is_ok(),
                None => true,
            },
            Some(Event::Dropped(dropped)) => {
                self.received.send(Received::Dropped(dropped.count)).await.is_ok()
            }
            Some(Event::Opened(_)) | None => true,
        }
    }

    fn heard(&self, received: &v1::Received) -> Option<Received> {
        let at =
            received.at.as_ref().and_then(|at| jiff::Timestamp::new(at.seconds, at.nanos).ok());
        let port = self.port.clone();
        let heard = match &received.protocol {
            Some(v1::received::Protocol::Ax25(frame)) => {
                ui_of(frame).map(|ui| Received::Ui { port, at, ui })
            }
            Some(v1::received::Protocol::Arngll(heard)) => {
                datagram_of(heard).map(|datagram| Received::Arngll { port, at, datagram })
            }
            None => return None,
        };
        heard.inspect_err(|why| log::warn!("a datagram received cannot be named: {why}")).ok()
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

fn sent_of(sent: &v1::Sent) -> Result<Sent, super::Malformed> {
    match &sent.protocol {
        Some(v1::sent::Protocol::Ax25(_)) => Ok(Sent::Ax25),
        Some(v1::sent::Protocol::Arngll(arngll)) => {
            Ok(Sent::Arngll { acknowledged: arngll.acknowledged, tries: arngll.tries })
        }
        None => Err(super::Malformed::absent("protocol")),
    }
}

fn datagram_of(heard: &v1::arngll::Received) -> Result<Datagram, super::Malformed> {
    let address = |address: Option<&v1::arngll::Address>| {
        arngll::Address::try_from(address.ok_or_else(|| super::Malformed::absent("address"))?)
    };
    let relay = match (heard.relay.as_ref(), v1::arngll::Direction::try_from(heard.direction)) {
        (None, _) => None,
        (Some(relay), Ok(v1::arngll::Direction::TowardRelay)) => {
            Some(Relay::Toward(address(Some(relay))?))
        }
        (Some(relay), Ok(v1::arngll::Direction::FromRelay)) => {
            Some(Relay::From(address(Some(relay))?))
        }
        (Some(_), _) => return Err(super::Malformed::of("direction", "is not a relay's")),
    };
    Ok(Datagram {
        source: address(heard.source.as_ref())?,
        destination: address(heard.destination.as_ref())?,
        relay,
        payload: Bytes::copy_from_slice(&heard.payload),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ui_frame_with_no_source_is_malformed() {
        let frame = v1::ax25::UiFrame {
            source: None,
            destination: Some(station::Id::parse("W1AW-5").unwrap().into()),
            ..Default::default()
        };
        assert_eq!(ui_of(&frame).unwrap_err().field(), "address");
    }
}
