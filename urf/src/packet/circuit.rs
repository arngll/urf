// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::fmt;

use bytes::Bytes;
use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::StreamExt;

use super::log::{Asker, Log, Packet};
use super::protocols::{Calls, Events};
use super::{Error, Gone, Held, Patience, ended};
use crate::wire::calls::{
    self, Attach, AttachEvent, AttachRequest, Cause, CircuitStatus, Connected, Control, Event,
};
use crate::wire::{Malformed, OptionRefused, Setting};

const UP: usize = 8;
const WRITES: usize = 4;
const RECEIVED: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum Closed<P: Calls> {
    Ended(Cause<P::Ended>),
    Gone(Gone),
}

impl<P: Calls<Ended: fmt::Display>> fmt::Display for Closed<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended(cause) => cause.fmt(f),
            Self::Gone(gone) => gone.fmt(f),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Received<P: Calls> {
    Packet(Bytes),
    Qualified(P::Qualified),
    Reset(P::Reset),
    Lost { cause: Cause<P::Lost>, bytes: Option<u64> },
    Closed(Closed<P>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unsent {
    #[error("{length} bytes is more than the largest packet, {largest}")]
    TooLarge { length: usize, largest: u32 },
    #[error("the circuit is closed")]
    Closed,
}

enum Write<P: Calls> {
    Packet(Packet<P>),
    Option(Control<P>, Asker<P>),
    Disconnect(Option<P::Clear>),
}

pub struct Writer<P: Calls> {
    writes: mpsc::Sender<Write<P>>,
    aborts: mpsc::Sender<Option<P::Clear>>,
    largest: u32,
}

impl<P: Calls> Clone for Writer<P> {
    fn clone(&self) -> Self {
        let (writes, aborts) = (self.writes.clone(), self.aborts.clone());
        Self { writes, aborts, largest: self.largest }
    }
}

impl<P: Calls> Writer<P> {
    pub fn largest_packet(&self) -> u32 {
        self.largest
    }

    pub async fn send(&self, data: Bytes) -> Result<(), Unsent> {
        self.packet(Packet::Data(data)).await
    }

    pub async fn write(&self, mut data: Bytes, longest: u32) -> Result<(), Unsent> {
        let longest = usize::try_from(longest.min(self.largest)).unwrap_or(usize::MAX).max(1);
        while !data.is_empty() {
            self.send(data.split_to(longest.min(data.len()))).await?;
        }
        Ok(())
    }

    pub async fn send_qualified(&self, data: P::Qualified) -> Result<(), Unsent> {
        self.packet(Packet::Qualified(data)).await
    }

    async fn packet(&self, packet: Packet<P>) -> Result<(), Unsent> {
        let (length, largest) = (packet.len(), self.largest);
        if length as u64 > u64::from(largest) {
            return Err(Unsent::TooLarge { length, largest });
        }
        self.writes.send(Write::Packet(packet)).await.map_err(|_| Unsent::Closed)
    }

    pub async fn set(
        &self,
        setting: P::Setting,
    ) -> Result<Result<P::Setting, OptionRefused>, Unsent> {
        self.option(Control::Set(setting)).await
    }

    pub async fn get(
        &self,
        name: <P::Setting as Setting>::Name,
    ) -> Result<Result<P::Setting, OptionRefused>, Unsent> {
        self.option(Control::Get(name)).await
    }

    async fn option(
        &self,
        control: Control<P>,
    ) -> Result<Result<P::Setting, OptionRefused>, Unsent> {
        let (asker, answer) = oneshot::channel();
        self.writes.send(Write::Option(control, asker)).await.map_err(|_| Unsent::Closed)?;
        answer.await.map_err(|_| Unsent::Closed)
    }

    pub async fn disconnect(&self, clear: Option<P::Clear>) {
        let _ = self.writes.send(Write::Disconnect(clear)).await;
    }

    pub async fn abort(&self, clear: Option<P::Clear>) {
        let _ = self.aborts.send(clear).await;
    }
}

pub struct Circuit<P: Calls> {
    held: Held,
    descriptor: calls::Circuit<P>,
    number: u64,
    established: P::Established,
    writer: Writer<P>,
    received: mpsc::Receiver<Received<P>>,
    closed: Option<Closed<P>>,
}

impl<P: Calls> Circuit<P> {
    pub(super) fn attach(held: Held, connected: Connected<P>) -> Self {
        let Connected { circuit: descriptor, number, established } = connected;
        let (writes, written) = mpsc::channel(WRITES);
        let (aborts, aborted) = mpsc::channel(1);
        let (deliver, received) = mpsc::channel(RECEIVED);
        let writer = Writer { writes, aborts, largest: P::largest_packet(&established) };
        let attachment = Attachment {
            patience: held.patience(),
            held: held.clone(),
            circuit: descriptor.clone(),
            log: Log::default(),
            read: 0,
            last_event: 0,
            writes: written,
            aborts: aborted,
            ending: false,
            deliver,
        };
        tokio::spawn(attachment.run());
        Self { held, descriptor, number, established, writer, received, closed: None }
    }

    pub fn number(&self) -> u64 {
        self.number
    }

    pub fn established(&self) -> &P::Established {
        &self.established
    }

    pub fn writer(&self) -> Writer<P> {
        self.writer.clone()
    }

    pub async fn send(&self, data: Bytes) -> Result<(), Unsent> {
        self.writer.send(data).await
    }

    pub async fn recv(&mut self) -> Received<P> {
        if let Some(closed) = &self.closed {
            return Received::Closed(closed.clone());
        }
        let gone = || Received::Closed(Closed::Gone(Gone::Forgotten));
        let received = self.received.recv().await.unwrap_or_else(gone);
        if let Received::Closed(closed) = &received {
            self.closed = Some(closed.clone());
        }
        received
    }

    pub async fn status(&self) -> Result<CircuitStatus<P>, Error> {
        let reply = self
            .held
            .persist(&mut self.held.patience(), |line| {
                let circuit = Some(P::stat(self.descriptor.clone()));
                async move {
                    PacketClient::new(line).circuit_stat(v1::CircuitStatRequest { circuit }).await
                }
            })
            .await?;
        let status = reply.protocol.ok_or_else(|| Malformed::absent("circuit.protocol"))?;
        Ok(P::status(status)?)
    }

    pub async fn disconnect(mut self, clear: Option<P::Clear>) -> Closed<P> {
        self.writer.disconnect(clear).await;
        self.until_closed().await
    }

    pub async fn abort(mut self, clear: Option<P::Clear>) -> Closed<P> {
        self.writer.abort(clear).await;
        self.until_closed().await
    }

    async fn until_closed(&mut self) -> Closed<P> {
        loop {
            if let Received::Closed(closed) = self.recv().await {
                return closed;
            }
        }
    }
}

enum Over<P: Calls> {
    Closed(Cause<P::Ended>),
    Broken(Error),
    Aborted,
}

struct Attachment<P: Calls> {
    held: Held,
    patience: Patience,
    circuit: calls::Circuit<P>,
    log: Log<P>,
    read: u64,
    last_event: u64,
    writes: mpsc::Receiver<Write<P>>,
    aborts: mpsc::Receiver<Option<P::Clear>>,
    ending: bool,
    deliver: mpsc::Sender<Received<P>>,
}

struct Stream<P: Calls> {
    up: mpsc::Sender<AttachRequest<P>>,
    events: Events<AttachEvent<P>>,
    waiting: VecDeque<AttachRequest<P>>,
}

impl<P: Calls> Attachment<P> {
    async fn run(mut self) {
        let closed = loop {
            let over = match self.open().await {
                Ok(stream) => self.carry(stream).await,
                Err(why) => Over::Broken(why),
            };
            match over {
                Over::Closed(cause) => break Closed::Ended(cause),
                Over::Aborted => {}
                Over::Broken(why) => {
                    if let Err(gone) = self.recover(why).await {
                        break Closed::Gone(gone);
                    }
                }
            }
        };
        self.writes.close();
        let _ = self.deliver.send(Received::Closed(closed)).await;
    }

    async fn recover(&mut self, why: Error) -> Result<(), Gone> {
        let Error::Refused(status) = why else {
            return Err(why.into());
        };
        match self.held.overcome(status, &mut self.patience).await {
            Ok(()) => Ok(()),
            Err(Error::Refused(status)) if !self.ending => {
                ::log::error!("packetd refused what was written: {}", status.message());
                self.end(Control::Disconnect(None));
                Ok(())
            }
            Err(why) => Err(why.into()),
        }
    }

    fn end(&mut self, control: Control<P>) {
        self.log.abandon(control);
        self.ending = true;
        self.writes.close();
    }

    async fn open(&mut self) -> Result<Stream<P>, Error> {
        let attach =
            Attach { circuit: self.circuit.clone(), read: self.read, last_event: self.last_event };
        let (up, mut events) = self
            .held
            .persist(&mut self.patience, |line| {
                let (up, written) = mpsc::channel(UP);
                let first = up.try_send(AttachRequest::Attach(attach.clone()));
                async move {
                    first.map_err(|_| ended())?;
                    Ok(P::attach(line, written).await?.map(|events| (up, events)))
                }
            })
            .await?;
        match events.next().await.unwrap_or_else(|| Err(ended().into()))? {
            AttachEvent::Attached { accepted } => {
                Ok(Stream { up, events, waiting: self.log.resume(accepted) })
            }
            _ => Err(Malformed::new("event", "precedes attached").into()),
        }
    }

    async fn carry(&mut self, mut stream: Stream<P>) -> Over<P> {
        loop {
            let writing = stream.waiting.is_empty() && !self.ending && self.log.has_room();
            tokio::select! {
                Some(clear) = self.aborts.recv() => {
                    self.end(Control::Abort(clear));
                    self.aborts.close();
                    return Over::Aborted;
                }
                Ok(room) = stream.up.reserve(), if !stream.waiting.is_empty() => {
                    if let Some(request) = stream.waiting.pop_front() {
                        room.send(request);
                    }
                }
                write = self.writes.recv(), if writing => {
                    stream.waiting.extend(self.write(write));
                }
                () = self.deliver.closed(), if !self.writes.is_closed() => self.writes.close(),
                (room, event) = next(self.deliver.clone(), &mut stream.events) => {
                    match self.take(event) {
                        Ok(Some(received)) => {
                            if let Some(room) = room {
                                room.send(received);
                            }
                        }
                        Ok(None) => {}
                        Err(over) => return over,
                    }
                }
            }
        }
    }

    fn write(&mut self, write: Option<Write<P>>) -> Vec<AttachRequest<P>> {
        match write {
            Some(Write::Packet(packet)) => self.log.wrote(packet),
            Some(Write::Option(control, asker)) => vec![self.log.asked(control, Some(asker))],
            Some(Write::Disconnect(clear)) => self.disconnect(clear),
            None => self.disconnect(None),
        }
    }

    fn disconnect(&mut self, clear: Option<P::Clear>) -> Vec<AttachRequest<P>> {
        self.ending = true;
        self.writes.close();
        vec![self.log.asked(Control::Disconnect(clear), None)]
    }

    fn take(
        &mut self,
        event: Option<Result<AttachEvent<P>, Error>>,
    ) -> Result<Option<Received<P>>, Over<P>> {
        let event = event.unwrap_or_else(|| Err(ended().into()));
        match event.map_err(Over::Broken)? {
            AttachEvent::Attached { .. } => Ok(None),
            AttachEvent::Data(data) => {
                self.read += data.len() as u64;
                Ok(Some(Received::Packet(data)))
            }
            AttachEvent::Qualified(data) => {
                self.read += P::qualified(&data).len() as u64;
                Ok(Some(Received::Qualified(data)))
            }
            AttachEvent::Response(response) => {
                self.log.answered(response);
                Ok(None)
            }
            AttachEvent::Event(number, event) => {
                self.last_event = number;
                match event {
                    Event::Reset(why) => Ok(Some(Received::Reset(why))),
                    Event::Loss { cause, bytes } => Ok(Some(Received::Lost { cause, bytes })),
                    Event::Closed(cause) => Err(Over::Closed(cause)),
                }
            }
        }
    }
}

async fn next<P: Calls>(
    deliver: mpsc::Sender<Received<P>>,
    events: &mut Events<AttachEvent<P>>,
) -> (Option<mpsc::OwnedPermit<Received<P>>>, Option<Result<AttachEvent<P>, Error>>) {
    let room = deliver.reserve_owned().await.ok();
    (room, events.next().await)
}
