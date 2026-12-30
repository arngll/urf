// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::num::NonZeroU8;
use std::pin::Pin;
use std::sync::Weak;
use std::time::Instant;

use jiff::Timestamp;
use packet_api::v1::ErrorReason;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_stream::{Stream, StreamExt};
use tonic::Status;
use urf::packet::calls::{
    Attach, AttachEvent, AttachRequest, Cause, CircuitStatus, Control, Figures, Response, Unfit,
};
use urf::packet::status;
use urf::packet::wire::{Found, Local, Malformed, OptionRefused, ResetRefused, Setting, State};
use urf::rose;
use urf::rose::codec::packet::{InterruptData, ResetCause};
use urf_protocol::ax25::Pid;

use super::calls::Table;
use super::names::InUse;
use super::outbox::WAITING;
use super::rings::{Ended, Rings};
use super::{Number, Refused};
use crate::pids::{Carries, NotCarried};
use crate::session::{
    self, Ask, Clear, Closed, Reader, Received, Request, Room, Session, Tunes, Writer,
};
use crate::switch::{self, LinkKey};

pub(crate) struct Up {
    pub(crate) session: Session,
    pub(crate) heard: VecDeque<Received>,
    pub(crate) inbound: bool,
    pub(crate) carries: Carries,
}

pub(crate) type Said<P> = Result<AttachEvent<P>, Status>;

pub(crate) type Written<P> =
    Pin<Box<dyn Stream<Item = Result<AttachRequest<P>, Unreadable>> + Send + 'static>>;

#[derive(Debug)]
pub(crate) enum Unreadable {
    OutOfRange(Malformed),
    Over(Status),
}

impl From<Unfit> for Unreadable {
    fn from(unfit: Unfit) -> Self {
        match unfit {
            Unfit::OutOfRange(why) => Self::OutOfRange(why),
            Unfit::Malformed(why) => Self::Over(why.into()),
        }
    }
}

enum Message<P: Rings> {
    Attach(Attaching<P>),
    Abort(Option<Clear>, oneshot::Sender<Found>),
    Status(oneshot::Sender<CircuitStatus<P>>),
}

struct Attaching<P: Rings> {
    written: Written<P>,
    events: mpsc::Sender<Said<P>>,
    reply: oneshot::Sender<Result<(), Refused>>,
}

pub(crate) struct Handle<P: Rings> {
    messages: mpsc::UnboundedSender<Message<P>>,
    call: Number,
}

impl<P: Rings> Clone for Handle<P> {
    fn clone(&self) -> Self {
        Self { messages: self.messages.clone(), call: self.call }
    }
}

impl<P: Rings> Handle<P> {
    pub(crate) fn call(&self) -> Number {
        self.call
    }

    async fn ask<T>(
        &self,
        message: impl FnOnce(oneshot::Sender<T>) -> Message<P>,
    ) -> Result<T, Refused> {
        let (reply, replied) = oneshot::channel();
        self.messages.send(message(reply)).map_err(|_| Refused::Ended)?;
        replied.await.map_err(|_| Refused::Ended)
    }

    pub(crate) async fn attach(
        &self,
        written: Written<P>,
        events: mpsc::Sender<Said<P>>,
    ) -> Result<(), Refused> {
        self.ask(|reply| Message::Attach(Attaching { written, events, reply })).await?
    }

    pub(crate) async fn abort(&self, clear: Option<Clear>) -> Result<Found, Refused> {
        self.ask(|reply| Message::Abort(clear, reply)).await
    }

    pub(crate) async fn status(&self) -> Result<CircuitStatus<P>, Refused> {
        self.ask(Message::Status).await
    }
}

pub(crate) struct Mailbox<P: Rings>(mpsc::UnboundedReceiver<Message<P>>);

pub(crate) fn mailbox<P: Rings>(call: Number) -> (Handle<P>, Mailbox<P>) {
    let (messages, mailbox) = mpsc::unbounded_channel();
    (Handle { messages, call }, Mailbox(mailbox))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Disconnecting,
    Aborted,
    OwnerGone,
}

type Answer<P> = oneshot::Receiver<Option<<P as urf::packet::calls::Protocol>::Setting>>;

enum Asked<P: Rings> {
    Option(Answer<P>),
    Interrupt(oneshot::Receiver<Result<(), rose::wire::InterruptRefused>>),
    Reset(oneshot::Receiver<Result<(), ResetRefused>>),
}

impl<P: Rings> Asked<P> {
    async fn answer(&mut self) -> Option<Response<P>> {
        match self {
            Self::Option(answer) => answer.await.ok().map(answered),
            Self::Interrupt(answer) => {
                answer.await.ok().and_then(P::interrupted).map(Response::Interrupted)
            }
            Self::Reset(answer) => {
                Some(Response::Reset(answer.await.unwrap_or(Err(ResetRefused::NotReady))))
            }
        }
    }

    fn given_up(&self) -> Option<Response<P>> {
        match self {
            Self::Option(_) => Some(answered(None)),
            Self::Interrupt(_) => P::interrupted(Err(rose::wire::InterruptRefused::NotReady))
                .map(Response::Interrupted),
            Self::Reset(_) => Some(Response::Reset(Err(ResetRefused::NotReady))),
        }
    }
}

struct Beneath {
    figures: watch::Receiver<session::Figures>,
    seen: Option<LinkKey>,
}

impl Beneath {
    async fn changed(&mut self) {
        let seen = self.seen;
        let changed = self.figures.wait_for(|figures| figures.through != seen).await;
        let Ok(through) = changed.map(|figures| figures.through) else {
            return std::future::pending().await;
        };
        self.seen = through;
    }
}

struct Open<P: Rings> {
    events: mpsc::Sender<Said<P>>,
    saying: VecDeque<Said<P>>,
}

impl<P: Rings> Open<P> {
    async fn next(
        &mut self,
        heard: &mut VecDeque<Received>,
        reader: &mut Reader,
        beneath: &mut Beneath,
    ) -> Out<P> {
        let Ok(room) = self.events.clone().reserve_owned().await else {
            return Out::Lost;
        };
        if let Some(said) = self.saying.pop_front() {
            return Out::Say(room, said);
        }
        tokio::select! {
            biased;
            () = self.events.closed() => Out::Lost,
            () = beneath.changed() => Out::Moved(room),
            received = hear(heard, reader) => Out::Heard(room, received),
        }
    }
}

enum Output<P: Rings> {
    Awaited,
    Open(Open<P>),
    Over,
}

impl<P: Rings> Output<P> {
    fn has_room(&self) -> bool {
        matches!(self, Self::Open(open) if open.saying.len() < WAITING)
    }

    fn say(&mut self, said: Said<P>) {
        if let Self::Open(open) = self {
            open.saying.push_back(said);
        }
    }

    async fn next(
        &mut self,
        heard: &mut VecDeque<Received>,
        reader: &mut Reader,
        beneath: &mut Beneath,
        over: bool,
    ) -> Out<P> {
        match self {
            Self::Open(open) => return open.next(heard, reader, beneath).await,
            Self::Awaited if over => std::future::pending().await,
            Self::Awaited => reader.ended().await,
            Self::Over => while reader.recv().await.is_some() {},
        }
        Out::Ended
    }
}

enum Out<P: Rings> {
    Say(mpsc::OwnedPermit<Said<P>>, Said<P>),
    Heard(mpsc::OwnedPermit<Said<P>>, Received),
    Moved(mpsc::OwnedPermit<Said<P>>),
    Lost,
    Ended,
}

struct Input<P: Rings> {
    written: Option<Written<P>>,
    queue: VecDeque<Request>,
    asked: Option<Asked<P>>,
}

enum In<P: Rings> {
    Read(Option<Result<AttachRequest<P>, Unreadable>>),
    Answered(Option<Response<P>>),
    Room(Room),
}

impl<P: Rings> Input<P> {
    fn none() -> Self {
        Self { written: None, queue: VecDeque::new(), asked: None }
    }

    fn new(written: Written<P>) -> Self {
        Self { written: Some(written), ..Self::none() }
    }

    fn stop(&mut self) {
        self.written = None;
        self.asked = None;
    }

    fn send(&mut self, room: Room) {
        if let Some(request) = self.queue.pop_front() {
            let _ = room.ask(request);
        }
    }

    async fn next(&mut self, writer: &Writer, answerable: bool) -> In<P> {
        match self {
            Self { queue, .. } if !queue.is_empty() => {
                if let Ok(room) = writer.room().await {
                    return In::Room(room);
                }
            }
            Self { asked: Some(asked), .. } => return In::Answered(asked.answer().await),
            Self { written: Some(written), .. } if answerable => {
                return In::Read(written.next().await);
            }
            _ => {}
        }
        std::future::pending().await
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Crossed {
    packets: u64,
    bytes: u64,
}

impl Crossed {
    fn add(&mut self, bytes: usize) {
        self.packets += 1;
        self.bytes += bytes as u64;
    }
}

struct Task<P: Rings> {
    reader: Reader,
    beneath: Beneath,
    writer: Writer,
    heard: VecDeque<Received>,
    input: Input<P>,
    output: Output<P>,
    accepted: Crossed,
    delivered: Crossed,
    own: Vec<P::Setting>,
    carries: Carries,
    number: Number,
    inbound: bool,
    since: Timestamp,
    connected: Instant,
    established: P::Established,
    switch: switch::Handle,
    ending: Option<Ending>,
    ended: Option<Cause<P::Ended>>,
    over: bool,
}

async fn hear(heard: &mut VecDeque<Received>, reader: &mut Reader) -> Received {
    match heard.pop_front() {
        Some(received) => received,
        None => reader.recv().await.unwrap_or(Received::Closed(Closed::DaemonShutdown)),
    }
}

pub(crate) struct Setup<P: Rings> {
    pub(crate) number: Number,
    pub(crate) up: Up,
    pub(crate) mailbox: Mailbox<P>,
    pub(crate) switch: switch::Handle,
    pub(crate) table: Weak<Table<P>>,
}

pub(crate) fn start<P: Rings>(setup: Setup<P>, established: &P::Established) {
    let Setup { number, up: Up { session, heard, inbound, carries }, mailbox, switch, table } =
        setup;
    let (reader, writer) = session.split();
    let task = Task {
        beneath: Beneath { figures: reader.watch_figures(), seen: None },
        reader,
        writer,
        heard,
        input: Input::none(),
        output: Output::Awaited,
        accepted: Crossed::default(),
        delivered: Crossed::default(),
        own: P::own(established, &carries),
        carries,
        number,
        inbound,
        since: Timestamp::now(),
        connected: Instant::now(),
        established: established.clone(),
        switch,
        ending: None,
        ended: None,
        over: false,
    };
    tokio::spawn(async move {
        task.run(mailbox).await;
        if let Some(table) = table.upgrade() {
            table.forget_circuit(number);
        }
    });
}

impl<P: Rings> Task<P> {
    async fn run(mut self, mut mailbox: Mailbox<P>) {
        let mut reaped = false;
        while !self.finished() {
            let answerable = self.output.has_room();
            let Self { reader, beneath, writer, heard, input, output, over, .. } = &mut self;
            tokio::select! {
                message = mailbox.0.recv(), if !reaped => {
                    reaped = message.is_none();
                    self.told(message);
                }
                out = output.next(heard, reader, beneath, *over) => self.out(out),
                read = input.next(writer, answerable) => self.read(read),
            }
        }
    }

    fn finished(&self) -> bool {
        self.over
            && match self.output {
                Output::Awaited => self.ending.is_some(),
                Output::Open(_) => false,
                Output::Over => true,
            }
    }

    fn told(&mut self, message: Option<Message<P>>) {
        match message {
            Some(Message::Attach(Attaching { written, events, reply })) => {
                let _ = reply.send(self.attach(written, events));
            }
            Some(Message::Abort(clear, reply)) => drop(reply.send(self.abort(clear))),
            Some(Message::Status(reply)) => drop(reply.send(self.status())),
            None => self.reaped(),
        }
    }

    fn state(&self) -> State {
        match self.ending {
            _ if self.closed().is_some() => State::Closed,
            Some(_) => State::Disconnecting,
            None => State::Connected,
        }
    }

    fn closed(&self) -> Option<Closed> {
        if !self.writer.gone() {
            return None;
        }
        Some(self.reader.figures().closed.unwrap_or(Closed::DaemonShutdown))
    }

    fn status(&mut self) -> CircuitStatus<P> {
        let ended = self.closed().map(|why| self.ended(why));
        CircuitStatus {
            number: self.number.0,
            circuit: None,
            inbound: self.inbound,
            attached: matches!(self.output, Output::Open(_)),
            state: self.state(),
            since: self.since,
            established: self.current(),
            figures: self.figures(),
            call: self.call_status(),
            ended,
            effective_packet_size: self.effective_packet_size(),
        }
    }

    fn effective_packet_size(&self) -> Option<u32> {
        let size = self.reader.figures().effective_packet_size?;
        self.carries.is_stream().then_some(size.get())
    }

    fn current(&self) -> P::Established {
        P::current(&self.established, &self.reader.figures(), |beneath| {
            self.switch.link_on(beneath)
        })
    }

    fn moved(&mut self) -> Option<AttachEvent<P>> {
        let now = self.current();
        let through = P::moved(&self.established, &now)?;
        self.established = now;
        Some(AttachEvent::Through(through))
    }

    fn call_status(&self) -> Option<P::CallStatus> {
        P::call_status(self.reader.figures().call?, Instant::now())
    }

    fn figures(&self) -> Figures {
        let (sent, received) = (self.accepted, self.delivered);
        let session::Figures { taken, frames, sending, resets, .. } = self.reader.figures();
        let waiting = sent.packets.saturating_sub(taken);
        let unsent = waiting.saturating_add(sending.unsent as u64);
        Figures {
            packets_sent: sent.packets,
            packets_received: received.packets,
            bytes_sent: sent.bytes,
            bytes_received: received.bytes,
            frames_sent: frames.sent,
            frames_received: frames.received,
            retransmissions: frames.again,
            rejects: frames.rejects,
            round_trip: sending.round_trip,
            window: sending.window.map_or(0, NonZeroU8::get).into(),
            unsent: u32::try_from(unsent).unwrap_or(u32::MAX),
            unacknowledged: u32::try_from(sending.unacknowledged).unwrap_or(u32::MAX),
            since_heard: frames.heard.unwrap_or(self.connected).elapsed(),
            sequence: sending.sequence,
            resets,
        }
    }

    fn attach(
        &mut self,
        written: Written<P>,
        events: mpsc::Sender<Said<P>>,
    ) -> Result<(), Refused> {
        if !matches!(self.output, Output::Awaited) {
            return Err(Refused::AlreadyOpen);
        }
        self.output = Output::Open(Open { events, saying: VecDeque::new() });
        if self.ending.is_none() {
            self.input = Input::new(written);
        }
        Ok(())
    }

    fn abort(&mut self, clear: Option<Clear>) -> Found {
        if self.writer.gone() {
            self.unattended();
            return Found::Ended;
        }
        if self.ending != Some(Ending::Aborted) {
            self.ending = Some(Ending::Aborted);
            if let Some(response) = self.input.asked.as_ref().and_then(Asked::given_up) {
                self.respond(response);
            }
            self.input = Input::none();
            self.writer.abort(clear);
        }
        Found::Live
    }

    fn reaped(&mut self) {
        self.unattended();
        self.input.stop();
        self.disconnect(Ending::OwnerGone, None);
    }

    fn unattended(&mut self) {
        if matches!(self.output, Output::Awaited) {
            self.output = Output::Over;
        }
    }

    fn hang_up(&mut self) {
        self.input.stop();
        self.disconnect(Ending::Disconnecting, None);
    }

    fn disconnect(&mut self, ending: Ending, clear: Option<Clear>) {
        if self.ending.is_none() && !self.writer.gone() {
            self.ending = Some(ending);
            self.writer.leaves();
            self.input.queue.push_back(Request::Disconnect(clear));
        }
    }

    fn out(&mut self, out: Out<P>) {
        match out {
            Out::Say(room, said) => self.say(room, said),
            Out::Heard(room, received) => {
                if let Some(event) = self.heard(received) {
                    self.say(room, Ok(event));
                }
            }
            Out::Moved(room) => {
                if let Some(event) = self.moved() {
                    self.say(room, Ok(event));
                }
            }
            Out::Lost => {
                self.output = Output::Over;
                self.hang_up();
            }
            Out::Ended => self.over = true,
        }
    }

    fn say(&mut self, room: mpsc::OwnedPermit<Said<P>>, said: Said<P>) {
        let last = matches!(said, Err(_) | Ok(AttachEvent::Closed(_)));
        room.send(said);
        if last {
            self.output = Output::Over;
        }
    }

    fn packet(&mut self, pid: Pid, data: bytes::Bytes) -> Option<AttachEvent<P>> {
        let length = data.len();
        let event = if self.carries.every_pid() {
            self.carries.check(pid).ok()?;
            AttachEvent::Under(P::under(pid, data)?)
        } else {
            AttachEvent::Data(data)
        };
        self.delivered.add(length);
        Some(event)
    }

    fn qualified(&mut self, data: bytes::Bytes) -> Option<AttachEvent<P>> {
        let length = data.len();
        let qualified = P::qualify(data)?;
        self.delivered.add(length);
        Some(AttachEvent::Qualified(qualified))
    }

    fn heard(&mut self, received: Received) -> Option<AttachEvent<P>> {
        match received {
            Received::Data { pid, data } => self.packet(pid, data),
            Received::Qualified(data) => self.qualified(data),
            Received::Closed(why) => {
                self.over = true;
                Some(AttachEvent::Closed(self.ended(why)))
            }
            Received::Connected(_) | Received::Progress(_) => None,
            told @ (Received::Interrupt(_)
            | Received::Reset(_)
            | Received::Lost(_)
            | Received::Dropped { .. }) => told_as_event(told),
        }
    }

    fn ended(&mut self, why: Closed) -> Cause<P::Ended> {
        let owed = self.accepted.packets > self.reader.figures().acknowledged;
        let cause = || match self.ending {
            Some(Ending::Aborted) => Cause::Local(Local::Aborted),
            Some(Ending::OwnerGone) => Cause::Local(Local::OwnerGone),
            Some(Ending::Disconnecting) => Ended { why, asked: true, owed }.told::<P>(),
            None => Ended { why, asked: false, owed }.told::<P>(),
        };
        self.ended.get_or_insert_with(cause).clone()
    }

    fn respond(&mut self, response: Response<P>) {
        self.output.say(Ok(AttachEvent::Response(response)));
    }

    fn refuse(&mut self, why: impl Into<Status>) {
        self.output.say(Err(why.into()));
        self.hang_up();
    }

    fn read(&mut self, read: In<P>) {
        match read {
            In::Read(None) => self.hang_up(),
            In::Read(Some(Ok(message))) => self.written(message),
            In::Read(Some(Err(why))) => self.unreadable(why),
            In::Answered(answer) => {
                self.input.asked = None;
                if let Some(response) = answer {
                    self.respond(response);
                }
            }
            In::Room(room) => self.input.send(room),
        }
    }

    fn unreadable(&mut self, why: Unreadable) {
        match why {
            Unreadable::Over(status) => self.refuse(status),
            Unreadable::OutOfRange(why) if self.ending.is_some() => self.refuse(why),
            Unreadable::OutOfRange(_) => {
                self.respond(Response::Refused(OptionRefused::OutOfRange));
            }
        }
    }

    fn written(&mut self, message: AttachRequest<P>) {
        match message {
            AttachRequest::Attach(_) => {
                self.refuse(Malformed::new("attach", "only the first message names a circuit"));
            }
            AttachRequest::Control(Control::Disconnect(clear)) => {
                self.respond(Response::Disconnecting);
                self.disconnect(Ending::Disconnecting, clear.map(P::clear));
            }
            _ if self.ending.is_some() => {
                self.refuse(Malformed::new("message", "follows the end of the circuit"));
            }
            AttachRequest::Data(data) => {
                self.write_data(P::pid(&self.own), data);
            }
            AttachRequest::Under(packet) => {
                let (pid, data) = P::named(packet);
                match self.may_write(pid) {
                    Ok(()) => self.write_data(pid, data),
                    Err(why) => self.refuse(why),
                }
            }
            AttachRequest::Qualified(data) => {
                let data = P::qualified(data);
                self.write(data.len(), Request::Qualified(data));
            }
            AttachRequest::Flush if self.carries.is_stream() => {
                self.input.queue.push_back(Request::Flush);
            }
            AttachRequest::Flush => {
                self.refuse(Malformed::new("flush", "the circuit is not a stream"));
            }
            AttachRequest::Control(Control::Set(setting)) => self.tune(Ask::Set(setting)),
            AttachRequest::Control(Control::Get(name)) => self.tune(Ask::Get(name)),
            AttachRequest::Control(Control::Interrupt(data)) => self.interrupt(P::interrupt(data)),
            AttachRequest::Control(Control::Reset(why)) => self.reset(why.map(P::clear)),
        }
    }

    fn may_write(&self, pid: Pid) -> Result<(), Status> {
        if pid == P::pid(&self.own) {
            return Ok(());
        }
        let named = u8::from(pid);
        self.carries.check(pid).map_err(|why| match why {
            NotCarried::OnePid => {
                let why = format!("{named:#04X} is not the circuit's PID");
                Malformed::new("data.pid", why).into()
            }
            NotCarried::Providers => {
                Malformed::new("data.pid", format!("{named:#04X} is the provider's")).into()
            }
            NotCarried::Listed => InUse.into(),
        })
    }

    fn interrupt(&mut self, data: InterruptData) {
        let (interrupting, replied) = session::Interrupting::new(data);
        self.input.queue.push_back(Request::Interrupt(interrupting));
        self.input.asked = Some(Asked::Interrupt(replied));
    }

    fn reset(&mut self, why: Option<Clear>) {
        if !P::may_reset(&self.own) {
            return self.respond(Response::Reset(Err(ResetRefused::NoReset)));
        }
        let cause = why.map_or(ResetCause::DteOriginated, |clear| u8::from(clear.cause).into());
        let diagnostic = why.map_or(0, |clear| clear.diagnostic);
        let (resetting, replied) = session::Resetting::new(cause, diagnostic);
        self.input.queue.push_back(Request::Reset(resetting));
        self.input.asked = Some(Asked::Reset(replied));
    }

    fn write_data(&mut self, pid: Pid, data: bytes::Bytes) {
        let length = data.len();
        let request = Request::Data { pid, data };
        if !self.carries.is_stream() {
            self.write(length, request);
        } else if length > 0 {
            self.accept(length, request);
        }
    }

    fn write(&mut self, length: usize, request: Request) {
        let most = P::largest_packet(&self.established, &self.reader.figures());
        if length > most as usize {
            let why = format!("{length} bytes is more than the {most} of a packet here");
            return self.refuse(Malformed::new("data", why));
        }
        self.accept(length, request);
    }

    fn accept(&mut self, length: usize, request: Request) {
        self.accepted.add(length);
        self.input.queue.push_back(request);
    }

    fn tune(&mut self, ask: Ask<P::Setting>) {
        let name = ask.name();
        if matches!(ask, Ask::Set(_)) && !P::LIVE.contains(&name) {
            return self.respond(answered(None));
        }
        if let Some(own) = self.own.iter_mut().find(|own| own.name() == name) {
            if let Ask::Set(setting) = ask {
                *own = setting;
            }
            let own = own.clone();
            return self.respond(answered(Some(own)));
        }
        let (tuning, replied) = session::Tuning::new(ask);
        self.input.queue.push_back(P::Setting::request(tuning));
        self.input.asked = Some(Asked::Option(replied));
    }
}

fn told_as_event<P: Rings>(told: Received) -> Option<AttachEvent<P>> {
    match told {
        Received::Interrupt(data) => P::interruption(data).map(AttachEvent::Interrupt),
        Received::Reset(why) => P::reset(why).map(AttachEvent::Reset),
        Received::Lost(why) => Some(AttachEvent::Lost(P::lost(why))),
        Received::Dropped { count } => P::dropped(count).map(AttachEvent::Dropped),
        Received::Progress(_)
        | Received::Connected(_)
        | Received::Data { .. }
        | Received::Qualified(_)
        | Received::Closed(_) => None,
    }
}

fn answered<P: Rings>(value: Option<P::Setting>) -> Response<P> {
    value.map_or(Response::Refused(OptionRefused::NotLive), Response::Option)
}

pub(crate) async fn first<P: Rings>(written: &mut Written<P>) -> Result<Attach<P>, Status> {
    match written.next().await {
        Some(Ok(AttachRequest::Attach(attach))) => Ok(attach),
        Some(Err(Unreadable::Over(status))) => Err(status),
        Some(Ok(_) | Err(Unreadable::OutOfRange(_))) | None => Err(status::refused(
            ErrorReason::NotAttachedFirst,
            "the first message on the stream names the circuit",
        )),
    }
}

#[cfg(test)]
mod tests;
