// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::{Closed, ConnectFailed, Error, Established, Handle, Local, NotEstablished, is};

const UP: usize = 8;
const FIRST_WAIT: Duration = Duration::from_millis(100);
const LONGEST_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Data(Bytes),
    Reset,
    Loss(Option<u64>),
    Closed(Closed),
}

fn up(message: v1::attach_up::Message) -> v1::AttachUp {
    v1::AttachUp { message: Some(message) }
}

type Up = Arc<Mutex<mpsc::Sender<v1::AttachUp>>>;

#[derive(Clone)]
pub struct Writer {
    up: Up,
}

impl Writer {
    fn sender(&self) -> mpsc::Sender<v1::AttachUp> {
        self.up.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub async fn send(&self, data: Bytes) -> Result<(), Closed> {
        self.sender()
            .send(up(v1::attach_up::Message::Data(data.to_vec())))
            .await
            .map_err(|_| Closed::Local(Local::Detached))
    }

    pub async fn disconnect(&self) {
        let _ = self.sender().send(up(v1::attach_up::Message::Disconnect(v1::Disconnect {}))).await;
    }

    pub async fn abort(&self) {
        let _ = self.sender().send(up(v1::attach_up::Message::Abort(v1::Abort {}))).await;
    }
}

pub struct Circuit {
    handle: Handle,
    circuit: v1::Circuit,
    number: u64,
    writer: Writer,
    events: tonic::Streaming<v1::CircuitEvent>,
    read: u64,
    generation: u64,
    established: Option<Established>,
    failed: Option<NotEstablished>,
    closed: Option<Closed>,
}

async fn open(
    handle: &Handle,
    circuit: &v1::Circuit,
    read: u64,
) -> Result<(mpsc::Sender<v1::AttachUp>, tonic::Streaming<v1::CircuitEvent>), tonic::Status> {
    let (tx, rx) = mpsc::channel(UP);
    let attach = v1::Attach { circuit: Some(circuit.clone()), read };
    let _ = tx.send(up(v1::attach_up::Message::Attach(attach))).await;
    let events = handle.packet().attach(ReceiverStream::new(rx)).await?.into_inner();
    Ok((tx, events))
}

async fn opened(
    handle: &Handle,
    circuit: &v1::Circuit,
    read: u64,
) -> Result<(mpsc::Sender<v1::AttachUp>, tonic::Streaming<v1::CircuitEvent>), Error> {
    match open(handle, circuit, read).await {
        Err(status) if is(&status, v1::ErrorReason::NotRegistered) => {
            handle.reregister().await?;
            Ok(open(handle, circuit, read).await?)
        }
        opened => Ok(opened?),
    }
}

impl Circuit {
    pub(super) async fn attach(
        handle: Handle,
        circuit: v1::Circuit,
        number: u64,
        established: Option<Established>,
    ) -> Result<Self, Error> {
        let (tx, events) = opened(&handle, &circuit, 0).await?;
        let generation = handle.generation();
        Ok(Self {
            handle,
            circuit,
            number,
            writer: Writer { up: Arc::new(Mutex::new(tx)) },
            events,
            read: 0,
            generation,
            established,
            failed: None,
            closed: None,
        })
    }

    pub fn number(&self) -> u64 {
        self.number
    }

    pub fn writer(&self) -> Writer {
        self.writer.clone()
    }

    pub async fn send(&self, data: Bytes) -> Result<(), Closed> {
        self.writer.send(data).await
    }

    pub async fn established(&mut self) -> Result<Established, NotEstablished> {
        loop {
            if let Some(outcome) = self.outcome() {
                return outcome;
            }
            if let Some(event) = self.next().await {
                self.unexpected(event);
            }
        }
    }

    fn outcome(&self) -> Option<Result<Established, NotEstablished>> {
        if let Some(established) = &self.established {
            return Some(Ok(established.clone()));
        }
        if let Some(failed) = &self.failed {
            return Some(Err(failed.clone()));
        }
        self.closed.map(|closed| Err(NotEstablished::Closed(closed)))
    }

    fn unexpected(&mut self, event: Event) {
        if let Event::Closed(closed) = event {
            self.closed = Some(closed);
        } else {
            log::warn!("circuit {}: {event:?} before it was established", self.number);
        }
    }

    pub async fn recv(&mut self) -> Event {
        loop {
            if let Some(closed) = self.closed {
                return Event::Closed(closed);
            }
            if let Some(event) = self.next().await {
                return event;
            }
        }
    }

    async fn next(&mut self) -> Option<Event> {
        match self.events.message().await {
            Ok(Some(event)) => self.read_event(event.event?),
            Ok(None) | Err(_) => {
                self.reattach().await;
                None
            }
        }
    }

    fn read_event(&mut self, event: v1::circuit_event::Event) -> Option<Event> {
        use v1::circuit_event::Event as E;
        match event {
            E::Attached(attached) => {
                self.learn(attached.established.as_ref());
                None
            }
            E::Established(established) => {
                self.learn(Some(&established));
                None
            }
            E::ConnectFailed(failed) => {
                self.failed = Some(
                    ConnectFailed::try_from(&failed)
                        .map_or_else(NotEstablished::Malformed, NotEstablished::Failed),
                );
                self.closed = Some(Closed::Unknown);
                None
            }
            E::Data(data) => {
                self.read += data.len() as u64;
                Some(Event::Data(Bytes::from(data)))
            }
            E::Reset(_) => Some(Event::Reset),
            E::Loss(loss) => Some(Event::Loss(loss.bytes)),
            E::Outstanding(_) | E::Options(_) => None,
            E::Closed(closed) => {
                let closed = Closed::from(&closed);
                self.closed = Some(closed);
                Some(Event::Closed(closed))
            }
        }
    }

    fn learn(&mut self, established: Option<&v1::Established>) {
        let Some(established) = established else {
            return;
        };
        match Established::try_from(established) {
            Ok(established) => self.established = Some(established),
            Err(why) => {
                log::warn!("circuit {}: {why}", self.number);
                if self.established.is_none() {
                    self.failed = Some(NotEstablished::Malformed(why));
                }
            }
        }
    }

    async fn reattach(&mut self) {
        let mut wait = FIRST_WAIT;
        loop {
            if self.handle.generation() != self.generation {
                self.closed = Some(Closed::Local(Local::Restarted));
                return;
            }
            match opened(&self.handle, &self.circuit, self.read).await {
                Ok((tx, events)) => {
                    *self.writer.up.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = tx;
                    self.events = events;
                    return;
                }
                Err(Error::Status(status))
                    if is(&status, v1::ErrorReason::StaleInstance)
                        || is(&status, v1::ErrorReason::UnknownDescriptor) =>
                {
                    self.closed = Some(Closed::Local(Local::Restarted));
                    return;
                }
                Err(why) => {
                    log::debug!("circuit {}: attaching again: {why}", self.number);
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(LONGEST_WAIT);
                }
            }
        }
    }

    pub async fn disconnect(mut self) -> Closed {
        self.writer.disconnect().await;
        self.until_closed().await
    }

    pub async fn abort(mut self) -> Closed {
        self.writer.abort().await;
        self.until_closed().await
    }

    async fn until_closed(&mut self) -> Closed {
        loop {
            if let Event::Closed(closed) = self.recv().await {
                return closed;
            }
        }
    }
}

impl Drop for Circuit {
    fn drop(&mut self) {
        if self.closed.is_some() {
            return;
        }
        let (handle, circuit) = (self.handle.clone(), self.circuit.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { handle.disconnect(circuit).await });
        }
    }
}
