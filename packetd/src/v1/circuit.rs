// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v0 as v1;
use tokio::sync::{mpsc, oneshot, watch};
use tonic::Status;
use urf_protocol::ax25::Pid;

use crate::acks::Timer;
use crate::listener::Kind;
use crate::objects::Number;
use crate::session::{self, Received};

pub(crate) const RETENTION: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Connecting,
    Held,
    Established,
    Closing,
    Closed,
}

impl State {
    pub(crate) fn wire(self) -> v1::State {
        match self {
            Self::Connecting => v1::State::Connecting,
            Self::Held => v1::State::Held,
            Self::Established => v1::State::Established,
            Self::Closing => v1::State::Closing,
            Self::Closed => v1::State::Closed,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub(crate) state: State,
    pub(crate) established: v1::Established,
    pub(crate) attached: bool,
}

pub(crate) type Events = mpsc::Sender<Result<v1::CircuitEvent, Status>>;

pub(crate) enum Up {
    Data(Bytes),
    Disconnect,
    Abort,
    Paclen(Option<NonZeroU16>),
}

enum Command {
    Attach { read: u64, events: Events, accepted: oneshot::Sender<u64> },
    Up(Up),
    Accept { paclen: Option<NonZeroU16>, reply: oneshot::Sender<Result<v1::Established, State>> },
    Refuse,
    Expire,
    Paclen(Option<NonZeroU16>),
}

#[derive(Clone)]
pub(crate) struct Handle {
    commands: mpsc::Sender<Command>,
    snapshot: watch::Receiver<Snapshot>,
    pub(crate) owner: Number,
    pub(crate) inbound: bool,
    pub(crate) opened: jiff::Timestamp,
}

pub(crate) struct Opened {
    pub(crate) owner: Number,
    pub(crate) number: Number,
    pub(crate) protocol: Kind,
    pub(crate) established: v1::Established,
    pub(crate) session: Option<crate::listener::Answer<()>>,
    pub(crate) paclen: Option<NonZeroU16>,
    pub(crate) outstanding: bool,
    pub(crate) failed: Option<v1::ConnectFailed>,
    pub(crate) discarded: Option<Arc<crate::switch::Discarded>>,
}

pub(crate) fn connecting(opened: Opened, forgotten: mpsc::UnboundedSender<Number>) -> Handle {
    start(opened, State::Connecting, forgotten, None)
}

pub(crate) fn held(
    opened: Opened,
    forgotten: mpsc::UnboundedSender<Number>,
    hold: (Duration, Arc<dyn Timer>),
) -> Handle {
    start(opened, State::Held, forgotten, Some(hold))
}

fn start(
    opened: Opened,
    state: State,
    forgotten: mpsc::UnboundedSender<Number>,
    hold: Option<(Duration, Arc<dyn Timer>)>,
) -> Handle {
    let (commands, mailbox) = mpsc::channel(8);
    let snapshot = Snapshot { state, established: opened.established.clone(), attached: false };
    let (shown, snapshot) = watch::channel(snapshot);
    let handle = Handle {
        commands: commands.clone(),
        snapshot,
        owner: opened.owner,
        inbound: state == State::Held,
        opened: jiff::Timestamp::now(),
    };
    if let Some((after, timer)) = hold {
        let commands = commands.clone();
        tokio::spawn(async move {
            timer.elapse(after).await;
            let _ = commands.send(Command::Expire).await;
        });
    }
    let number = opened.number;
    let task = Task::new(opened, state, shown);
    tokio::spawn(async move {
        task.run(mailbox).await;
        let _ = forgotten.send(number);
    });
    handle
}

impl Handle {
    pub(crate) fn snapshot(&self) -> Snapshot {
        self.snapshot.borrow().clone()
    }

    pub(crate) async fn attach(&self, read: u64, events: Events) -> Option<u64> {
        let (accepted, answer) = oneshot::channel();
        self.commands.send(Command::Attach { read, events, accepted }).await.ok()?;
        answer.await.ok()
    }

    pub(crate) async fn up(&self, up: Up) -> bool {
        self.commands.send(Command::Up(up)).await.is_ok()
    }

    pub(crate) async fn accept(
        &self,
        paclen: Option<NonZeroU16>,
    ) -> Result<v1::Established, State> {
        let (reply, answer) = oneshot::channel();
        if self.commands.send(Command::Accept { paclen, reply }).await.is_err() {
            return Err(State::Closed);
        }
        answer.await.unwrap_or(Err(State::Closed))
    }

    pub(crate) async fn paclen(&self, paclen: Option<NonZeroU16>) -> bool {
        self.commands.send(Command::Paclen(paclen)).await.is_ok()
    }

    pub(crate) async fn refuse(&self) {
        let _ = self.commands.send(Command::Refuse).await;
    }

    pub(crate) async fn state_changed(&mut self) -> Option<State> {
        self.snapshot.changed().await.ok()?;
        Some(self.snapshot.borrow().state)
    }
}

struct Task {
    protocol: Kind,
    state: State,
    shown: watch::Sender<Snapshot>,
    reader: Option<session::Reader>,
    writer: Option<session::Writer>,
    held: Option<crate::served::Held<()>>,
    paclen: Option<NonZeroU16>,
    cut_to: Option<NonZeroU16>,
    attachment: Option<Events>,
    pending: VecDeque<v1::CircuitEvent>,
    delivered: u64,
    accepted: u64,
    closed_said: bool,
    disconnecting: bool,
    failed: Option<v1::ConnectFailed>,
    counts: Option<watch::Receiver<session::Outstanding>>,
    discarded: Option<Arc<crate::switch::Discarded>>,
}

impl Task {
    fn new(opened: Opened, state: State, shown: watch::Sender<Snapshot>) -> Self {
        let (reader, writer, held) = match opened.session {
            Some(crate::listener::Answer::Up(session)) => {
                let (reader, writer) = session.split();
                (Some(reader), Some(writer), None)
            }
            Some(crate::listener::Answer::Held(held)) => (None, None, Some(held)),
            None => (None, None, None),
        };
        let counts =
            reader.as_ref().filter(|_| opened.outstanding).map(session::Reader::outstanding);
        let mut task = Self {
            protocol: opened.protocol,
            state,
            shown,
            reader,
            writer,
            held,
            paclen: opened.paclen,
            cut_to: None,
            attachment: None,
            pending: VecDeque::new(),
            delivered: 0,
            accepted: 0,
            closed_said: false,
            disconnecting: false,
            failed: None,
            counts,
            discarded: opened.discarded,
        };
        if let Some(failed) = opened.failed {
            task.fail(failed);
        }
        task
    }

    async fn run(mut self, mut mailbox: mpsc::Receiver<Command>) {
        loop {
            if self.closed_said && self.attachment.is_none() {
                return;
            }
            let listening =
                self.reader.is_some() && self.pending.is_empty() && self.state != State::Held;
            tokio::select! {
                command = mailbox.recv() => match command {
                    Some(command) => self.obey(command).await,
                    None => return,
                },
                received = recv(self.reader.as_mut()), if listening => self.heard(received),
                Some(counts) = changed(self.counts.as_mut()), if listening => self.counted(counts),
                () = tokio::time::sleep(RETENTION), if self.state == State::Closed => return,
            }
            self.flush().await;
        }
    }

    async fn obey(&mut self, command: Command) {
        match command {
            Command::Attach { read, events, accepted } => self.attach(read, events, accepted),
            Command::Up(Up::Data(data)) => self.write(data).await,
            Command::Up(Up::Disconnect) => self.disconnect().await,
            Command::Up(Up::Abort) => self.abort(),
            Command::Up(Up::Paclen(paclen)) | Command::Paclen(paclen) => self.paclen = paclen,
            Command::Accept { paclen, reply } => {
                let _ = reply.send(self.accept(paclen).await);
            }
            Command::Refuse => self.refuse(v1::local::Reason::RefusedByUs),
            Command::Expire => {
                if self.state == State::Held {
                    self.refuse(v1::local::Reason::HoldExpired);
                }
            }
        }
    }

    fn show(&self) {
        let attached = self.attachment.is_some();
        let state = self.state;
        self.shown.send_modify(|snapshot| {
            snapshot.state = state;
            snapshot.attached = attached;
        });
    }

    fn attach(&mut self, read: u64, events: Events, accepted: oneshot::Sender<u64>) {
        if let Some(old) = self.attachment.replace(events) {
            let _ = old.try_send(Err(replaced()));
        }
        let snapshot = self.shown.borrow().clone();
        let established = matches!(self.state, State::Established | State::Closing)
            .then(|| snapshot.established.clone());
        let attached =
            v1::Attached { state: self.state.wire().into(), established, accepted: self.accepted };
        let mut first = vec![event(v1::circuit_event::Event::Attached(attached))];
        if read < self.delivered {
            first.push(event(v1::circuit_event::Event::Loss(v1::Loss {
                cause: Some(v1::loss::Cause::Local(local(v1::local::Reason::Detached))),
                bytes: Some(self.delivered - read),
            })));
            self.delivered = read;
        }
        for (at, e) in first.into_iter().enumerate() {
            self.pending.insert(at, e);
        }
        let _ = accepted.send(self.accepted);
        self.show();
    }

    async fn write(&mut self, data: Bytes) {
        if self.state != State::Established {
            return;
        }
        let Some(writer) = self.writer.clone() else {
            return;
        };
        let length = data.len() as u64;
        let paclen = self.paclen;
        let cut = std::mem::replace(&mut self.cut_to, paclen);
        let sent = tokio::task::spawn_blocking(move || {
            if cut != paclen {
                writer.cut_to(paclen)?;
            }
            writer.send(Pid::NoLayer3, data)
        })
        .await;
        if matches!(sent, Ok(Ok(()))) {
            self.accepted += length;
        }
    }

    async fn disconnect(&mut self) {
        match self.state {
            State::Connecting => self.abandon(),
            State::Held => self.refuse(v1::local::Reason::RefusedByUs),
            State::Established => {
                self.disconnecting = true;
                self.state = State::Closing;
                if let Some(writer) = self.writer.clone() {
                    let _ = tokio::task::spawn_blocking(move || writer.disconnect()).await;
                }
                self.show();
            }
            State::Closing | State::Closed => {}
        }
    }

    fn abandon(&mut self) {
        if let Some(writer) = self.writer.take() {
            let _ = writer.disconnect();
        }
        self.reader = None;
        self.close(closed_local(v1::local::Reason::Aborted));
    }

    fn abort(&mut self) {
        match self.state {
            State::Connecting => self.abandon(),
            State::Held => self.refuse(v1::local::Reason::RefusedByUs),
            State::Established | State::Closing => {
                self.writer = None;
                self.reader = None;
                self.close(closed_local(v1::local::Reason::Aborted));
            }
            State::Closed => {}
        }
    }

    fn refuse(&mut self, why: v1::local::Reason) {
        if self.state != State::Held {
            return;
        }
        self.writer = None;
        discard(self.reader.take(), self.discarded.as_deref());
        self.held = None;
        self.close(closed_local(why));
    }

    async fn accept(&mut self, paclen: Option<NonZeroU16>) -> Result<v1::Established, State> {
        if self.state != State::Held {
            return Err(self.state);
        }
        if let Some(held) = self.held.take() {
            let Ok(session) = held.accept(urf::wire::Settings::default()).await else {
                self.close(closed_local(v1::local::Reason::NoRoom));
                return Err(State::Closed);
            };
            let (reader, writer) = session.split();
            self.counts = None;
            self.reader = Some(reader);
            self.writer = Some(writer);
        }
        match recv(self.reader.as_mut()).await {
            Some(Received::Connected(_)) => {}
            other => {
                self.heard(other);
                return Err(State::Closed);
            }
        }
        if paclen.is_some() {
            self.paclen = paclen;
        }
        self.state = State::Established;
        self.show();
        Ok(self.shown.borrow().established.clone())
    }

    fn heard(&mut self, received: Option<Received>) {
        match received {
            Some(Received::Progress(_)) => {}
            Some(Received::Connected(_)) => {
                if self.state == State::Connecting {
                    self.state = State::Established;
                    let established = self.shown.borrow().established.clone();
                    self.pending
                        .push_back(event(v1::circuit_event::Event::Established(established)));
                    self.show();
                }
            }
            Some(Received::Data { data, .. } | Received::Qualified(data)) => {
                self.pending.push_back(event(v1::circuit_event::Event::Data(data.to_vec())));
            }
            Some(Received::Reset(why)) => {
                self.pending.push_back(event(v1::circuit_event::Event::Reset(reset(why))));
            }
            Some(Received::Lost(why)) => {
                self.pending.push_back(event(v1::circuit_event::Event::Loss(loss(why))));
            }
            Some(Received::Closed(why)) => self.ended(why),
            None => self.ended(session::Closed::DaemonShutdown),
        }
    }

    fn counted(&mut self, counts: session::Outstanding) {
        let ax25 = v1::ax25::Outstanding {
            unsent: u32::try_from(counts.unsent).unwrap_or(u32::MAX),
            unacknowledged: u32::from(counts.unacked),
            tries: u32::from(counts.tries),
        };
        self.pending.push_back(event(v1::circuit_event::Event::Outstanding(v1::Outstanding {
            protocol: Some(v1::outstanding::Protocol::Ax25(ax25)),
        })));
    }

    fn ended(&mut self, why: session::Closed) {
        self.reader = None;
        self.writer = None;
        if self.state == State::Connecting {
            self.fail(connect_failed(self.protocol, why));
        } else {
            self.close(closed(self.protocol, why, self.disconnecting));
        }
    }

    fn fail(&mut self, failed: v1::ConnectFailed) {
        self.failed = Some(failed);
        self.state = State::Closed;
        let closed = closed_after(&failed);
        self.pending.push_back(event(v1::circuit_event::Event::ConnectFailed(failed)));
        self.pending.push_back(event(v1::circuit_event::Event::Closed(closed)));
        self.show();
    }

    fn close(&mut self, closed: v1::Closed) {
        if self.state == State::Closed {
            return;
        }
        self.state = State::Closed;
        self.pending.push_back(event(v1::circuit_event::Event::Closed(closed)));
        self.show();
    }

    async fn flush(&mut self) {
        while let Some(next) = self.pending.pop_front() {
            let Some(attachment) = &self.attachment else {
                self.pending.push_front(next);
                return;
            };
            let length = match &next.event {
                Some(v1::circuit_event::Event::Data(data)) => data.len() as u64,
                _ => 0,
            };
            let is_closed = matches!(next.event, Some(v1::circuit_event::Event::Closed(_)));
            match attachment.send(Ok(next)).await {
                Ok(()) => {
                    self.delivered += length;
                    if is_closed {
                        self.closed_said = true;
                        self.attachment = None;
                        self.show();
                    }
                }
                Err(returned) => {
                    if let Ok(event) = returned.0 {
                        self.pending.push_front(event);
                    }
                    self.attachment = None;
                    self.show();
                    return;
                }
            }
        }
    }
}

fn discard(reader: Option<session::Reader>, discarded: Option<&crate::switch::Discarded>) {
    let (Some(mut reader), Some(discarded)) = (reader, discarded) else {
        return;
    };
    reader.close();
    while let Ok(Some(received)) = reader.try_recv() {
        if let Received::Data { data, .. } | Received::Qualified(data) = received {
            discarded.text(&data);
        }
    }
}

async fn changed(
    counts: Option<&mut watch::Receiver<session::Outstanding>>,
) -> Option<session::Outstanding> {
    let counts = counts?;
    counts.changed().await.ok()?;
    Some(*counts.borrow_and_update())
}

async fn recv(reader: Option<&mut session::Reader>) -> Option<Received> {
    match reader {
        Some(reader) => reader.recv().await,
        None => std::future::pending().await,
    }
}

pub(crate) fn replaced() -> Status {
    crate::v1::status(
        tonic::Code::Aborted,
        v1::ErrorReason::Replaced,
        "a newer attachment took over",
    )
}

fn event(event: v1::circuit_event::Event) -> v1::CircuitEvent {
    v1::CircuitEvent { event: Some(event) }
}

pub(crate) fn local(reason: v1::local::Reason) -> v1::Local {
    v1::Local { reason: reason.into() }
}

fn closed_local(reason: v1::local::Reason) -> v1::Closed {
    v1::Closed { cause: Some(v1::closed::Cause::Local(local(reason))) }
}

fn reset(why: session::Reset) -> v1::Reset {
    use v1::ax25::reset::Reason;
    let ax25 =
        |reason: Reason| v1::reset::Protocol::Ax25(v1::ax25::Reset { reason: reason.into() });
    let protocol = match why {
        session::Reset::Remote => ax25(Reason::Remote),
        session::Reset::FrameReject => ax25(Reason::FrameReject),
        session::Reset::Rose(session::Clear { cause, diagnostic }) => {
            v1::reset::Protocol::Rose(v1::rose::Reset {
                cause: u32::from(cause),
                diagnostic: u32::from(diagnostic),
            })
        }
    };
    v1::Reset { protocol: Some(protocol) }
}

fn loss(why: session::Loss) -> v1::Loss {
    use v1::ax25::loss::Reason;
    let reason = match why {
        session::Loss::Decompression => Reason::Decompression,
        session::Loss::BoundExceeded => Reason::BoundExceeded,
        session::Loss::Interleaved => Reason::Interleaved,
        session::Loss::Reassembly => Reason::Reassembly,
    };
    v1::Loss {
        cause: Some(v1::loss::Cause::Ax25(v1::ax25::Loss { reason: reason.into() })),
        bytes: None,
    }
}

fn ended_locally(why: session::Closed) -> Option<v1::local::Reason> {
    use v1::local::Reason;
    match why {
        session::Closed::LinkFailure => Some(Reason::PortDown),
        session::Closed::DaemonShutdown => Some(Reason::Stopping),
        session::Closed::Idle => Some(Reason::Idle),
        session::Closed::NoRoute => Some(Reason::NoRoute),
        session::Closed::AlreadyLinked | session::Closed::InternodeLink => {
            Some(Reason::AlreadyLinked)
        }
        session::Closed::Normal
        | session::Closed::Reset
        | session::Closed::FrameReject
        | session::Closed::Timeout
        | session::Closed::Busy
        | session::Closed::Cleared { .. } => None,
    }
}

pub(crate) fn connect_failed(protocol: Kind, why: session::Closed) -> v1::ConnectFailed {
    use v1::connect_failed::Cause;
    if let Some(reason) = ended_locally(why) {
        return v1::ConnectFailed { cause: Some(Cause::Local(local(reason))) };
    }
    let timed_out = why == session::Closed::Timeout;
    let cause = match protocol {
        Kind::Ax25 => Cause::Ax25(v1::ax25::ConnectFailed {
            reason: if timed_out {
                v1::ax25::connect_failed::Reason::TimedOut
            } else {
                v1::ax25::connect_failed::Reason::Refused
            }
            .into(),
        }),
        Kind::Netrom | Kind::Inp3 => Cause::Netrom(v1::netrom::ConnectFailed {
            reason: if timed_out {
                v1::netrom::connect_failed::Reason::TimedOut
            } else {
                v1::netrom::connect_failed::Reason::Refused
            }
            .into(),
        }),
        Kind::Rose => Cause::Rose(cleared(why)),
    };
    v1::ConnectFailed { cause: Some(cause) }
}

fn closed_after(failed: &v1::ConnectFailed) -> v1::Closed {
    use v1::connect_failed::Cause;
    let cause = match &failed.cause {
        Some(Cause::Local(local)) => v1::closed::Cause::Local(*local),
        Some(Cause::Ax25(ax25)) => {
            let reason = if ax25.reason() == v1::ax25::connect_failed::Reason::TimedOut {
                v1::ax25::closed::Reason::TimedOut
            } else {
                v1::ax25::closed::Reason::Disconnected
            };
            v1::closed::Cause::Ax25(v1::ax25::Closed { reason: reason.into() })
        }
        Some(Cause::Netrom(netrom)) => {
            let reason = if netrom.reason() == v1::netrom::connect_failed::Reason::TimedOut {
                v1::netrom::closed::Reason::TimedOut
            } else {
                v1::netrom::closed::Reason::Disconnected
            };
            v1::closed::Cause::Netrom(v1::netrom::Closed { reason: reason.into() })
        }
        Some(Cause::Rose(cleared)) => v1::closed::Cause::Rose(*cleared),
        None => v1::closed::Cause::Local(local(v1::local::Reason::Aborted)),
    };
    v1::Closed { cause: Some(cause) }
}

fn cleared(why: session::Closed) -> v1::rose::Cleared {
    let (cause, diagnostic, local) = match why {
        session::Closed::Cleared { cause, diagnostic, local, .. } => {
            (u32::from(cause), u32::from(diagnostic), local)
        }
        session::Closed::Busy => (0x05, 0, false),
        _ => (0, 0, why == session::Closed::Timeout),
    };
    v1::rose::Cleared { cause, diagnostic, local }
}

fn closed(protocol: Kind, why: session::Closed, ours: bool) -> v1::Closed {
    use v1::closed::Cause;
    if let Some(reason) = ended_locally(why) {
        return closed_local(reason);
    }
    let cause = match protocol {
        Kind::Ax25 => {
            use v1::ax25::closed::Reason;
            let reason = match (why, ours) {
                (session::Closed::Reset, _) => Reason::Reset,
                (session::Closed::FrameReject, _) => Reason::FrameReject,
                (session::Closed::Timeout, true) => Reason::ShutdownUnacknowledged,
                (session::Closed::Timeout, false) => Reason::TimedOut,
                (_, true) => Reason::Shutdown,
                (_, false) => Reason::Disconnected,
            };
            Cause::Ax25(v1::ax25::Closed { reason: reason.into() })
        }
        Kind::Netrom | Kind::Inp3 => {
            use v1::netrom::closed::Reason;
            let reason = match (why, ours) {
                (session::Closed::Timeout, true) => Reason::ShutdownUnacknowledged,
                (session::Closed::Timeout, false) => Reason::TimedOut,
                (session::Closed::Reset, _) => Reason::Reset,
                (_, true) => Reason::Shutdown,
                (_, false) => Reason::Disconnected,
            };
            Cause::Netrom(v1::netrom::Closed { reason: reason.into() })
        }
        Kind::Rose => Cause::Rose(cleared(why)),
    };
    v1::Closed { cause: Some(cause) }
}
