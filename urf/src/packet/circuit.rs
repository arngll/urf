// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Weak};

use bytes::Bytes;
use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::StreamExt;

use super::protocols::{Calls, Events};
use super::{Error, Gone, Held, ended, gone, over};
use crate::packet::calls::{
    self, Abort, Attach, AttachEvent, AttachRequest, Cause, CircuitStatus, Connected, Control,
    Response,
};
use crate::packet::wire::{
    Found, Kind, LARGEST_PACKET, Malformed, OptionRefused, ResetRefused, Setting,
};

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
    Under(P::Under),
    Qualified(P::Qualified),
    Reset(P::Reset),
    Lost(P::Lost),
    Dropped(P::Drops),
    Through(P::Through),
    Closed(Closed<P>),
    Interrupt(P::Interrupt),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unsent {
    #[error("{length} bytes is more than the largest packet, {largest}")]
    TooLarge { length: usize, largest: u32 },
    #[error("the circuit is closed")]
    Closed,
}

enum Asker<P: Calls> {
    Option(oneshot::Sender<Result<P::Setting, OptionRefused>>),
    Interrupt(oneshot::Sender<P::Interrupted>),
    Reset(oneshot::Sender<Result<(), ResetRefused>>),
    Disconnect(oneshot::Sender<()>),
}

enum Packet<P: Calls> {
    Data(Bytes),
    Under(P::Under),
    Qualified(P::Qualified),
}

impl<P: Calls> Packet<P> {
    fn len(&self) -> usize {
        match self {
            Self::Data(data) => data.len(),
            Self::Under(packet) => P::under(packet).len(),
            Self::Qualified(data) => P::qualified(data).len(),
        }
    }
}

impl<P: Calls> From<Packet<P>> for AttachRequest<P> {
    fn from(packet: Packet<P>) -> Self {
        match packet {
            Packet::Data(data) => Self::Data(data),
            Packet::Under(packet) => Self::Under(packet),
            Packet::Qualified(data) => Self::Qualified(data),
        }
    }
}

enum Write<P: Calls> {
    Packet(Packet<P>),
    Flush,
    Control(Control<P>, Asker<P>),
    Disconnect(Option<P::Clear>, oneshot::Sender<()>),
}

struct Descriptor<P: Calls> {
    held: Held,
    circuit: calls::Circuit<P>,
}

impl<P: Calls> Descriptor<P> {
    async fn status(&self) -> Result<CircuitStatus<P>, Error> {
        let request = v1::CircuitStatRequest { circuit: Some(P::stat(self.circuit.clone())) };
        let reply = self
            .held
            .ask(|line| async move { PacketClient::new(line).circuit_stat(request).await })
            .await?;
        let status = reply.protocol.ok_or_else(|| Malformed::absent("circuit.protocol"))?;
        Ok(P::status(status)?)
    }
}

struct Largest {
    known: AtomicU32,
    was_reset: AtomicBool,
}

impl Largest {
    fn new(connected_with: u32) -> Self {
        Self { known: AtomicU32::new(connected_with), was_reset: AtomicBool::new(false) }
    }

    fn known(&self) -> u32 {
        self.known.load(Ordering::Relaxed)
    }

    fn learn(&self, largest: u32) {
        self.known.store(largest, Ordering::Relaxed);
    }

    fn reset(&self) {
        self.was_reset.store(true, Ordering::Relaxed);
    }

    fn still_covers(&self, length: usize) -> bool {
        length as u64 <= u64::from(self.known()) && !self.was_reset.swap(false, Ordering::Relaxed)
    }
}

pub struct Writer<P: Calls> {
    writes: mpsc::Sender<Write<P>>,
    aborts: mpsc::Sender<Option<P::Clear>>,
    descriptor: Weak<Descriptor<P>>,
    largest: Arc<Largest>,
    kind: Kind,
}

impl<P: Calls> Clone for Writer<P> {
    fn clone(&self) -> Self {
        Self {
            writes: self.writes.clone(),
            aborts: self.aborts.clone(),
            descriptor: self.descriptor.clone(),
            largest: self.largest.clone(),
            kind: self.kind,
        }
    }
}

impl<P: Calls> Writer<P> {
    pub fn largest_packet(&self) -> u32 {
        self.largest.known()
    }

    pub async fn status(&self) -> Result<CircuitStatus<P>, Error> {
        let descriptor = self.descriptor.upgrade().ok_or(Gone::Ended)?;
        descriptor.status().await
    }

    async fn largest_for(&self, length: usize) -> u32 {
        if self.largest.still_covers(length) {
            return self.largest.known();
        }
        let Some(descriptor) = self.descriptor.upgrade() else {
            return self.largest.known();
        };
        match descriptor.status().await {
            Ok(status) => self.largest.learn(P::largest_packet(&status.established)),
            Err(why) => ::log::debug!("asking for a circuit's largest packet: {why}"),
        }
        self.largest.known()
    }

    pub async fn send(&self, data: Bytes) -> Result<(), Unsent> {
        match self.kind {
            Kind::Packet => self.packet(Packet::Data(data)).await,
            Kind::Stream => self.send_octets(data).await,
        }
    }

    pub async fn flush(&self) -> Result<(), Unsent> {
        self.writes.send(Write::Flush).await.map_err(|_| Unsent::Closed)
    }

    async fn send_octets(&self, mut data: Bytes) -> Result<(), Unsent> {
        while !data.is_empty() {
            let message = data.split_to(data.len().min(LARGEST_PACKET as usize));
            let write = Write::Packet(Packet::Data(message));
            self.writes.send(write).await.map_err(|_| Unsent::Closed)?;
        }
        Ok(())
    }

    pub async fn send_under(&self, packet: P::Under) -> Result<(), Unsent> {
        self.packet(Packet::Under(packet)).await
    }

    pub async fn write(&self, mut data: Bytes, longest: u32) -> Result<(), Unsent> {
        let mut longest = usize::try_from(longest).unwrap_or(usize::MAX).max(1);
        while !data.is_empty() {
            let wanted = longest.min(data.len());
            let largest = usize::try_from(self.largest_for(wanted).await).unwrap_or(usize::MAX);
            longest = wanted.min(largest).max(1);
            self.send(data.split_to(longest)).await?;
        }
        Ok(())
    }

    pub async fn send_qualified(&self, data: P::Qualified) -> Result<(), Unsent> {
        self.packet(Packet::Qualified(data)).await
    }

    async fn packet(&self, packet: Packet<P>) -> Result<(), Unsent> {
        let length = packet.len();
        let largest = self.largest_for(length).await;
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
        self.control(control, Asker::Option(asker)).await?;
        answer.await.map_err(|_| Unsent::Closed)
    }

    pub async fn interrupt(&self, data: P::Interrupt) -> Result<P::Interrupted, Unsent> {
        let (asker, answer) = oneshot::channel();
        self.control(Control::Interrupt(data), Asker::Interrupt(asker)).await?;
        answer.await.map_err(|_| Unsent::Closed)
    }

    pub async fn reset(
        &self,
        why: Option<P::Clear>,
    ) -> Result<oneshot::Receiver<Result<(), ResetRefused>>, Unsent> {
        let (asker, answer) = oneshot::channel();
        self.control(Control::Reset(why), Asker::Reset(asker)).await?;
        Ok(answer)
    }

    async fn control(&self, control: Control<P>, asker: Asker<P>) -> Result<(), Unsent> {
        self.writes.send(Write::Control(control, asker)).await.map_err(|_| Unsent::Closed)
    }

    pub async fn disconnect(&self, clear: Option<P::Clear>) {
        self.disconnecting(clear).await;
    }

    pub async fn leave(&self, clear: Option<P::Clear>) {
        let _ = self.disconnecting(clear).await.await;
    }

    async fn disconnecting(&self, clear: Option<P::Clear>) -> oneshot::Receiver<()> {
        let (asker, answer) = oneshot::channel();
        let _ = self.writes.send(Write::Disconnect(clear, asker)).await;
        answer
    }

    pub async fn abort(&self, clear: Option<P::Clear>) {
        let _ = self.aborts.send(clear).await;
    }
}

pub struct Circuit<P: Calls> {
    descriptor: Arc<Descriptor<P>>,
    number: u64,
    established: P::Established,
    writer: Writer<P>,
    received: mpsc::Receiver<Received<P>>,
    closed: Option<Closed<P>>,
}

impl<P: Calls> Circuit<P> {
    pub(super) fn attach(held: Held, connected: Connected<P>, kind: Kind) -> Self {
        let Connected { circuit, number, established } = connected;
        let descriptor = Arc::new(Descriptor { held, circuit });
        let largest = Arc::new(Largest::new(P::largest_packet(&established)));
        let (writes, written) = mpsc::channel(WRITES);
        let (aborts, aborted) = mpsc::channel(1);
        let (deliver, received) = mpsc::channel(RECEIVED);
        let writer = Writer {
            writes,
            aborts,
            descriptor: Arc::downgrade(&descriptor),
            largest: largest.clone(),
            kind,
        };
        let attachment = Attachment {
            descriptor: descriptor.clone(),
            largest,
            asked: VecDeque::new(),
            writes: written,
            aborts: aborted,
            ending: false,
            deliver,
        };
        tokio::spawn(attachment.run());
        Self { descriptor, number, established, writer, received, closed: None }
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
        let gone = || Received::Closed(Closed::Gone(Gone::Ended));
        let received = self.received.recv().await.unwrap_or_else(gone);
        if let Received::Closed(closed) = &received {
            self.closed = Some(closed.clone());
        }
        received
    }

    pub async fn status(&self) -> Result<CircuitStatus<P>, Error> {
        self.descriptor.status().await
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

struct Attachment<P: Calls> {
    descriptor: Arc<Descriptor<P>>,
    largest: Arc<Largest>,
    asked: VecDeque<Asker<P>>,
    writes: mpsc::Receiver<Write<P>>,
    aborts: mpsc::Receiver<Option<P::Clear>>,
    ending: bool,
    deliver: mpsc::Sender<Received<P>>,
}

struct Stream<P: Calls> {
    up: mpsc::Sender<AttachRequest<P>>,
    events: Events<AttachEvent<P>>,
}

impl<P: Calls> Attachment<P> {
    async fn run(mut self) {
        let closed = match self.attached().await {
            Ok(cause) => Closed::Ended(cause),
            Err(why) => Closed::Gone(why.into()),
        };
        self.writes.close();
        let _ = self.deliver.send(Received::Closed(closed)).await;
    }

    async fn open(&self) -> Result<Stream<P>, Error> {
        let (up, written) = mpsc::channel(UP);
        let attach = Attach { circuit: self.descriptor.circuit.clone() };
        up.try_send(AttachRequest::Attach(attach)).map_err(|_| gone(ended()))?;
        let events = self.descriptor.held.ask(|line| P::attach(line, written)).await?;
        Ok(Stream { up, events })
    }

    async fn attached(&mut self) -> Result<Cause<P::Ended>, Error> {
        let stream = self.open().await?;
        self.carry(stream).await
    }

    async fn carry(&mut self, stream: Stream<P>) -> Result<Cause<P::Ended>, Error> {
        let Stream { up, mut events } = stream;
        loop {
            tokio::select! {
                Some(clear) = self.aborts.recv() => self.abort(clear),
                Some((room, write)) = written(&up, &mut self.writes), if !self.ending => {
                    room.send(self.write(write));
                }
                () = self.deliver.closed(), if !self.writes.is_closed() => self.writes.close(),
                (room, event) = next(self.deliver.clone(), &mut events) => {
                    let event = event.unwrap_or_else(|| Err(ended().into())).map_err(over)?;
                    let received = match event {
                        AttachEvent::Response(response) => {
                            self.answered(response);
                            continue;
                        }
                        AttachEvent::Closed(cause) => return Ok(cause),
                        AttachEvent::Data(data) => Received::Packet(data),
                        AttachEvent::Under(packet) => Received::Under(packet),
                        AttachEvent::Qualified(data) => Received::Qualified(data),
                        AttachEvent::Reset(why) => {
                            self.largest.reset();
                            Received::Reset(why)
                        }
                        AttachEvent::Dropped(count) => Received::Dropped(count),
                        AttachEvent::Through(through) => Received::Through(through),
                        AttachEvent::Lost(why) => Received::Lost(why),
                        AttachEvent::Interrupt(data) => Received::Interrupt(data),
                    };
                    if let Some(room) = room {
                        room.send(received);
                    }
                }
            }
        }
    }

    fn write(&mut self, write: Option<Write<P>>) -> AttachRequest<P> {
        match write {
            Some(Write::Packet(packet)) => packet.into(),
            Some(Write::Flush) => AttachRequest::Flush,
            Some(Write::Control(control, asker)) => {
                self.asked.push_back(asker);
                AttachRequest::Control(control)
            }
            Some(Write::Disconnect(clear, asker)) => {
                self.asked.push_back(Asker::Disconnect(asker));
                self.disconnect(clear)
            }
            None => self.disconnect(None),
        }
    }

    fn end(&mut self) {
        self.ending = true;
        self.writes.close();
    }

    fn disconnect(&mut self, clear: Option<P::Clear>) -> AttachRequest<P> {
        self.end();
        AttachRequest::Control(Control::Disconnect(clear))
    }

    fn abort(&mut self, clear: Option<P::Clear>) {
        self.end();
        self.aborts.close();
        let descriptor = self.descriptor.clone();
        tokio::spawn(async move {
            let abort = Abort::<P> { circuit: descriptor.circuit.clone(), clear };
            if let Err(why) = descriptor.held.abort(abort).await {
                ::log::debug!("aborting a circuit: {why}");
            }
        });
    }

    fn answered(&mut self, response: Response<P>) {
        match (self.asked.pop_front(), response) {
            (Some(Asker::Disconnect(asker)), Response::Disconnecting) => drop(asker.send(())),
            (None, Response::Disconnecting) => {}
            (Some(Asker::Option(asker)), Response::Option(setting)) => {
                drop(asker.send(Ok(setting)))
            }
            (Some(Asker::Option(asker)), Response::Refused(refused)) => {
                drop(asker.send(Err(refused)));
            }
            (Some(Asker::Interrupt(asker)), Response::Interrupted(answer)) => {
                drop(asker.send(answer));
            }
            (Some(Asker::Reset(asker)), Response::Reset(answer)) => {
                if answer.is_ok() {
                    self.largest.reset();
                }
                if let Err(Err(why)) = asker.send(answer) {
                    ::log::debug!("a reset of a circuit was refused: {why}");
                }
            }
            (asker, response) => {
                ::log::debug!("a response to nothing asked of its kind: {response:?}");
                drop(asker);
            }
        }
    }
}

impl Held {
    async fn abort<P: Calls>(&self, abort: Abort<P>) -> Result<Found, Error> {
        let request = v1::AbortRequest { protocol: Some(P::abort(abort)) };
        let reply =
            self.ask(|line| async move { PacketClient::new(line).abort(request).await }).await?;
        Ok(reply.found.into())
    }
}

type Room<'a, T> = mpsc::Permit<'a, T>;

async fn written<'a, P: Calls>(
    up: &'a mpsc::Sender<AttachRequest<P>>,
    writes: &mut mpsc::Receiver<Write<P>>,
) -> Option<(Room<'a, AttachRequest<P>>, Option<Write<P>>)> {
    let room = up.reserve().await.ok()?;
    Some((room, writes.recv().await))
}

async fn next<P: Calls>(
    deliver: mpsc::Sender<Received<P>>,
    events: &mut Events<AttachEvent<P>>,
) -> (Option<mpsc::OwnedPermit<Received<P>>>, Option<Result<AttachEvent<P>, Error>>) {
    let room = deliver.reserve_owned().await.ok();
    (room, events.next().await)
}
