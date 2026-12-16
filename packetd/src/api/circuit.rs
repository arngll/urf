// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::Instant;

use bytes::Bytes;
use jiff::Timestamp;
use packet_api::v1::ErrorReason;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::{Stream, StreamExt};
use tonic::Status;
use urf::wire::calls::{
    Attach, AttachEvent, AttachRequest, Cause, CircuitStatus, Control, Event, Figures, Response,
    Unfit,
};
use urf::wire::{Local, Malformed, OptionRefused, Setting, State, status};

use super::calls::Table;
use super::outbox::{Opened, WAITING};
use super::rings::Rings;
use super::{Number, Refused};
use crate::acks::Timer;
use crate::session::{self, Ask, Closed, Reader, Received, Request, Room, Session, Tunes, Writer};
use ledger::{Ledger, Resumed};

mod ledger;

const RETENTION: std::time::Duration = super::service::RETENTION;
const READ_AHEAD: usize = 2;

pub(crate) struct Up {
    pub(crate) session: Session,
    pub(crate) heard: VecDeque<Received>,
    pub(crate) inbound: bool,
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
    Status(oneshot::Sender<CircuitStatus<P>>),
}

struct Attaching<P: Rings> {
    attach: Attach<P>,
    written: Written<P>,
    said: Opened<Said<P>>,
    reply: oneshot::Sender<Result<(), Malformed>>,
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

    pub(crate) async fn attach(
        &self,
        attach: Attach<P>,
        written: Written<P>,
        said: Opened<Said<P>>,
    ) -> Result<(), Status> {
        let (reply, replied) = oneshot::channel();
        let attaching = Attaching { attach, written, said, reply };
        self.messages.send(Message::Attach(attaching)).map_err(|_| Refused::Forgotten)?;
        Ok(replied.await.map_err(|_| Refused::Forgotten)??)
    }

    pub(crate) async fn status(&self) -> Result<CircuitStatus<P>, Refused> {
        let (reply, replied) = oneshot::channel();
        self.messages.send(Message::Status(reply)).map_err(|_| Refused::Forgotten)?;
        replied.await.map_err(|_| Refused::Forgotten)
    }
}

pub(crate) struct Mailbox<P: Rings>(mpsc::UnboundedReceiver<Message<P>>);

pub(crate) fn mailbox<P: Rings>(call: Number) -> (Handle<P>, Mailbox<P>) {
    let (messages, mailbox) = mpsc::unbounded_channel();
    (Handle { messages, call }, Mailbox(mailbox))
}

enum Waiting<P: Rings> {
    Data(Bytes),
    Qualified(P::Qualified),
    Tune(Ask<P::Setting>),
    Disconnect(Option<P::Clear>),
}

enum Read<P: Rings> {
    Waits(Result<Waiting<P>, Unreadable>),
    Abort(Option<P::Clear>),
}

impl<P: Rings> From<Result<AttachRequest<P>, Unreadable>> for Read<P> {
    fn from(read: Result<AttachRequest<P>, Unreadable>) -> Self {
        let message = match read {
            Ok(message) => message,
            Err(why) => return Self::Waits(Err(why)),
        };
        Self::Waits(Ok(match message {
            AttachRequest::Attach(_) => {
                let why = Malformed::new("attach", "only the first message names a circuit");
                return Self::Waits(Err(Unreadable::Over(why.into())));
            }
            AttachRequest::Data(data) => Waiting::Data(data),
            AttachRequest::Qualified(data) => Waiting::Qualified(data),
            AttachRequest::Control(Control::Set(setting)) => Waiting::Tune(Ask::Set(setting)),
            AttachRequest::Control(Control::Get(name)) => Waiting::Tune(Ask::Get(name)),
            AttachRequest::Control(Control::Disconnect(clear)) => Waiting::Disconnect(clear),
            AttachRequest::Control(Control::Abort(clear)) => return Self::Abort(clear),
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Disconnecting,
    Aborted,
    OwnerGone,
}

type Answer<P> = oneshot::Receiver<Option<<P as urf::wire::calls::Protocol>::Setting>>;

struct Attached<P: Rings> {
    said: Opened<Said<P>>,
    saying: VecDeque<Said<P>>,
    written: Option<Written<P>>,
    ahead: VecDeque<Result<Waiting<P>, Unreadable>>,
    asked: Option<Answer<P>>,
}

enum Out<P: Rings> {
    Say(mpsc::OwnedPermit<Said<P>>),
    Heard(mpsc::OwnedPermit<Said<P>>, Received),
    Detached,
    Ended,
}

enum In<P: Rings> {
    Read(Option<Read<P>>),
    Answered(Option<Option<P::Setting>>),
    Turn(Option<Room>),
}

impl<P: Rings> Attached<P> {
    fn new(said: Opened<Said<P>>, written: Written<P>, saying: VecDeque<Said<P>>) -> Self {
        Self { said, saying, written: Some(written), ahead: VecDeque::new(), asked: None }
    }

    fn respond(&mut self, response: Response<P>) {
        self.saying.push_back(Ok(AttachEvent::Response(response)));
    }

    fn refuse(&mut self, why: impl Into<Status>) {
        self.saying.push_back(Err(why.into()));
        self.deaf();
    }

    fn cut_short(&mut self) {
        if self.asked.take().is_some() {
            self.respond(answered(None));
        }
        for message in std::mem::take(&mut self.ahead) {
            match message {
                Ok(Waiting::Data(_) | Waiting::Qualified(_)) => {}
                Ok(Waiting::Tune(_)) => self.respond(answered(None)),
                Ok(Waiting::Disconnect(_)) => self.respond(Response::Disconnecting),
                Err(Unreadable::OutOfRange(_)) => {
                    self.respond(Response::Refused(OptionRefused::OutOfRange));
                }
                Err(Unreadable::Over(status)) => return self.refuse(status),
            }
        }
        self.respond(Response::Aborted);
    }

    fn deaf(&mut self) {
        self.written = None;
        self.ahead.clear();
        self.asked = None;
    }

    async fn incoming(&mut self, writer: &Writer) -> In<P> {
        let Self { written, ahead, asked, saying, .. } = self;
        let answering = saying.len() < WAITING;
        let reading = answering && ahead.len() < READ_AHEAD;
        let read = async {
            match written {
                Some(written) if reading => In::Read(written.next().await.map(Read::from)),
                _ => std::future::pending().await,
            }
        };
        let turn = async {
            if let Some(asked) = asked {
                return In::Answered(asked.await.ok());
            }
            match ahead.front() {
                Some(Err(_)) if answering => In::Turn(None),
                Some(Ok(_)) if answering => match writer.room().await {
                    Ok(room) => In::Turn(Some(room)),
                    Err(session::Gone) => std::future::pending().await,
                },
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            turn = turn => turn,
            read = read => read,
        }
    }
}

struct Task<P: Rings> {
    reader: Reader,
    writer: Writer,
    heard: VecDeque<Received>,
    ledger: Ledger<P>,
    own: Option<P::Setting>,
    largest_packet: u32,
    number: Number,
    inbound: bool,
    since: Timestamp,
    connected: Instant,
    established: P::Established,
    ending: Option<Ending>,
    over: bool,
    attached: Option<Attached<P>>,
}

async fn hear(heard: &mut VecDeque<Received>, reader: &mut Reader) -> Received {
    match heard.pop_front() {
        Some(received) => received,
        None => reader.recv().await.unwrap_or(Received::Closed(Closed::DaemonShutdown)),
    }
}

async fn outgoing<P: Rings>(
    events: Option<mpsc::Sender<Said<P>>>,
    heard: &mut VecDeque<Received>,
    reader: &mut Reader,
    waiting: bool,
    over: bool,
) -> Out<P> {
    let Some(events) = events else {
        if over {
            return std::future::pending().await;
        }
        reader.ended().await;
        return Out::Ended;
    };
    let Ok(room) = events.clone().reserve_owned().await else {
        return Out::Detached;
    };
    if waiting {
        return Out::Say(room);
    }
    tokio::select! {
        biased;
        () = events.closed() => Out::Detached,
        received = hear(heard, reader) => Out::Heard(room, received),
    }
}

async fn incoming<P: Rings>(attached: Option<&mut Attached<P>>, writer: &Writer) -> In<P> {
    match attached {
        Some(attached) => attached.incoming(writer).await,
        None => std::future::pending().await,
    }
}

pub(crate) struct Setup<P: Rings> {
    pub(crate) number: Number,
    pub(crate) up: Up,
    pub(crate) mailbox: Mailbox<P>,
    pub(crate) table: Weak<Table<P>>,
    pub(crate) retention: Arc<dyn Timer>,
}

pub(crate) fn start<P: Rings>(setup: Setup<P>, established: &P::Established) {
    let Setup { number, up: Up { session, heard, inbound }, mailbox, table, retention } = setup;
    let (reader, writer) = session.split();
    let task = Task {
        reader,
        writer,
        heard,
        ledger: Ledger::new(),
        own: P::own(established),
        largest_packet: P::largest_packet(established),
        number,
        inbound,
        since: Timestamp::now(),
        connected: Instant::now(),
        established: established.clone(),
        ending: None,
        over: false,
        attached: None,
    };
    tokio::spawn(async move {
        task.run(mailbox, retention).await;
        if let Some(table) = table.upgrade() {
            table.forget_circuit(number);
        }
    });
}

impl<P: Rings> Task<P> {
    async fn run(mut self, mut mailbox: Mailbox<P>, timer: Arc<dyn Timer>) {
        let mut retention: Option<Pin<Box<dyn Future<Output = ()> + Send>>> = None;
        loop {
            match (&retention, self.over && self.attached.is_none()) {
                (None, true) => {
                    let timer = Arc::clone(&timer);
                    retention = Some(Box::pin(async move { timer.elapse(RETENTION).await }));
                }
                (Some(_), false) => retention = None,
                _ => {}
            }
            let forget = async {
                match &mut retention {
                    Some(retention) => retention.await,
                    None => std::future::pending().await,
                }
            };
            let (events, waiting) = self.to_say();
            let Self { reader, writer, heard, over, attached, .. } = &mut self;
            tokio::select! {
                message = mailbox.0.recv() => match message {
                    Some(Message::Attach(attaching)) => if !self.attach(attaching) { return },
                    Some(Message::Status(reply)) => drop(reply.send(self.status())),
                    None => return self.orphaned().await,
                },
                () = forget => return,
                out = outgoing(events, heard, reader, waiting, *over) => self.out(out),
                read = incoming(attached.as_mut(), writer) => self.read(read),
            }
        }
    }

    fn state(&self) -> State {
        match self.ending {
            _ if self.over => State::Closed,
            Some(_) => State::Disconnecting,
            None => State::Connected,
        }
    }

    fn status(&self) -> CircuitStatus<P> {
        CircuitStatus {
            number: self.number.0,
            circuit: None,
            inbound: self.inbound,
            attached: self.attached.is_some(),
            state: self.state(),
            since: self.since,
            established: self.established.clone(),
            figures: self.figures(),
        }
    }

    fn figures(&self) -> Figures {
        let (sent, received) = (self.ledger.accepted(), self.ledger.delivered());
        let session::Figures { taken, frames, sending } = self.reader.figures();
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
            window: sending.window.into(),
            unsent: u32::try_from(unsent).unwrap_or(u32::MAX),
            unacknowledged: u32::try_from(sending.unacknowledged).unwrap_or(u32::MAX),
            since_heard: frames.heard.unwrap_or(self.connected).elapsed(),
        }
    }

    fn to_say(&self) -> (Option<mpsc::Sender<Said<P>>>, bool) {
        let saying = self.attached.as_ref().is_some_and(|attached| !attached.saying.is_empty());
        let events = self.attached.as_ref().map(|attached| attached.said.events.clone());
        (events, saying || self.ledger.is_closed())
    }

    fn attach(&mut self, attaching: Attaching<P>) -> bool {
        let Attaching { attach, written, said, reply } = attaching;
        let resumed = match self.ledger.resume(&attach) {
            Ok(resumed) => resumed,
            Err(why) => {
                let _ = reply.send(Err(why));
                return true;
            }
        };
        if let Some(old) = self.attached.take() {
            old.said.replaced.cancel();
        }
        let _ = reply.send(Ok(()));
        let first = self.ledger.attached();
        match resumed {
            Resumed::Open(again) => {
                let saying = std::iter::once(first).chain(again).map(Ok).collect();
                let mut attached = Attached::new(said, written, saying);
                if self.ledger.is_closed() {
                    attached.deaf();
                }
                self.attached = Some(attached);
                true
            }
            Resumed::Over => {
                let _ = said.events.try_send(Ok(first));
                false
            }
        }
    }

    fn out(&mut self, out: Out<P>) {
        match out {
            Out::Say(room) => self.say(room),
            Out::Heard(room, received) => {
                if let Some(event) = self.heard(received) {
                    room.send(Ok(event));
                }
            }
            Out::Detached => self.attached = None,
            Out::Ended => self.over = true,
        }
    }

    fn say(&mut self, room: mpsc::OwnedPermit<Said<P>>) {
        let Some(attached) = &mut self.attached else { return };
        let (said, last) = match attached.saying.pop_front() {
            Some(said) => {
                let last = said.is_err();
                (Some(said), last)
            }
            None => (self.ledger.say_closed().map(Ok), true),
        };
        if let Some(said) = said {
            room.send(said);
        }
        if last {
            self.attached = None;
        }
    }

    fn heard(&mut self, received: Received) -> Option<AttachEvent<P>> {
        match received {
            Received::Data { data, .. } => {
                self.ledger.deliver(data.len());
                Some(AttachEvent::Data(data))
            }
            Received::Qualified(data) => {
                let length = data.len();
                let qualified = P::qualify(data)?;
                self.ledger.deliver(length);
                Some(AttachEvent::Qualified(qualified))
            }
            Received::Reset(why) => P::reset(why).map(|why| self.ledger.event(Event::Reset(why))),
            Received::Lost(why) => {
                let cause = Cause::Protocol(P::lost(why));
                Some(self.ledger.event(Event::Loss { cause, bytes: None }))
            }
            Received::Closed(why) => {
                self.ended(why);
                None
            }
            Received::Connected(_) | Received::Progress(_) => None,
        }
    }

    fn ended(&mut self, why: Closed) {
        self.ledger.close(match self.ending {
            Some(Ending::Aborted) => Cause::Local(Local::Aborted),
            Some(Ending::OwnerGone) => Cause::Local(Local::OwnerGone),
            Some(Ending::Disconnecting) => P::shut(why),
            None => P::ended(why),
        });
        self.over = true;
        if let Some(attached) = &mut self.attached {
            attached.deaf();
        }
    }

    fn read(&mut self, read: In<P>) {
        let Some(attached) = &mut self.attached else { return };
        match read {
            In::Read(None) => attached.written = None,
            In::Read(Some(Read::Abort(clear))) => {
                attached.cut_short();
                self.begin(Ending::Aborted);
                self.writer.abort(clear.map(P::clear));
            }
            In::Read(Some(Read::Waits(message))) => attached.ahead.push_back(message),
            In::Answered(answer) => {
                attached.asked = None;
                if let Some(value) = answer {
                    attached.respond(answered(value));
                }
            }
            In::Turn(room) => self.turn(room),
        }
    }

    fn turn(&mut self, room: Option<Room>) {
        let Some(attached) = &mut self.attached else { return };
        let message = match attached.ahead.pop_front() {
            Some(Ok(message)) => message,
            Some(Err(Unreadable::Over(status))) => return attached.refuse(status),
            Some(Err(Unreadable::OutOfRange(why))) if self.ending.is_some() => {
                return attached.refuse(why);
            }
            Some(Err(Unreadable::OutOfRange(_))) => {
                return attached.respond(Response::Refused(OptionRefused::OutOfRange));
            }
            None => return,
        };
        let Some(room) = room else { return };
        if self.ending.is_some() && !matches!(message, Waiting::Disconnect(_)) {
            return attached.refuse(Malformed::new("message", "follows the end of the circuit"));
        }
        self.take(message, room);
    }

    fn take(&mut self, message: Waiting<P>, room: Room) {
        match message {
            Waiting::Data(data) => {
                let length = data.len();
                let request = Request::Data { pid: P::pid(self.own.as_ref()), data };
                self.write(length, request, room);
            }
            Waiting::Qualified(data) => {
                let data = P::qualified(data);
                self.write(data.len(), Request::Qualified(data), room);
            }
            Waiting::Tune(ask) => self.tune(ask, room),
            Waiting::Disconnect(clear) => self.disconnect(clear, room),
        }
    }

    fn disconnect(&mut self, clear: Option<P::Clear>, room: Room) {
        if let Some(attached) = &mut self.attached {
            attached.respond(Response::Disconnecting);
        }
        if self.ending.is_none() {
            self.begin(Ending::Disconnecting);
            let _ = room.ask(Request::Disconnect(clear.map(P::clear)));
        }
    }

    fn write(&mut self, length: usize, request: Request, room: Room) {
        let Some(attached) = &mut self.attached else { return };
        let most = self.largest_packet;
        if length > most as usize {
            let why = format!("{length} bytes is more than the {most} of a packet here");
            return attached.refuse(Malformed::new("data", why));
        }
        if room.ask(request).is_ok() {
            self.ledger.accept(length);
        }
    }

    fn tune(&mut self, ask: Ask<P::Setting>, room: Room) {
        let Some(attached) = &mut self.attached else { return };
        let name = ask.name();
        if matches!(ask, Ask::Set(_)) && !P::LIVE.contains(&name) {
            return attached.respond(answered(None));
        }
        if let Some(own) = self.own.as_mut().filter(|own| own.name() == name) {
            if let Ask::Set(setting) = ask {
                *own = setting;
            }
            let own = own.clone();
            return attached.respond(answered(Some(own)));
        }
        let (tuning, replied) = session::Tuning::new(ask);
        if room.ask(P::Setting::request(tuning)).is_ok() {
            attached.asked = Some(replied);
        }
    }

    fn begin(&mut self, ending: Ending) {
        if !self.writer.gone() {
            self.ending = Some(ending);
        }
    }

    async fn orphaned(mut self) {
        let writer = self.writer.clone();
        let disconnecting = self.ending.is_some();
        if !disconnecting {
            self.begin(Ending::OwnerGone);
        }
        let disconnect = async {
            if !disconnecting && let Ok(room) = writer.room().await {
                let _ = room.ask(Request::Disconnect(None));
            }
        };
        tokio::join!(disconnect, self.drained());
    }

    async fn drained(&mut self) {
        while self.attached.is_some() {
            let (events, waiting) = self.to_say();
            let Self { reader, heard, over, .. } = self;
            let out = outgoing(events, heard, reader, waiting, *over).await;
            self.out(out);
        }
        while self.reader.recv().await.is_some() {}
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
