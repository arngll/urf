// SPDX-License-Identifier: ISC

//! A call to an address this station answers at, served here.
//!
//! A station reaches itself the way anyone else reaches it: the caller
//! names one of our addresses, and a listener for that address is
//! offered the call.  What makes it a loopback is only that there is no
//! medium in between, so there is nothing to modulate, nothing to
//! contend for, and nothing to retransmit.
//!
//! That is why no AX.25 state machine runs here.  SABM, T1 and the
//! transmit window exist to carry a link across something lossy and
//! shared; between two sessions on one host there is no such thing to
//! cross.  A loopback joins the two ends and passes what each writes to
//! the other.
//!
//! It runs on a thread because [`Attachment::requests`] is a crossbeam
//! channel, which is the same reason a link runs on one.
//!
//! A write waits for the far end to read it: there is no window to
//! leave it in and nothing to send RNR over.  An end that stops
//! reading holds back what the other writes, and not what it writes
//! itself.

use std::collections::VecDeque;

use std::time::{Duration, Instant};

use tracing::{debug, error, info};
use urf::packet::wire::{Bounded, Kind, Setting, Settings};
use urf::rose::codec::packet::ResetCause;
use urf::station;
use urf::{ax25, netrom, rose};
use urf_protocol::ax25::Pid;

use crate::listener::{Incoming, Listeners, NotTaken};
use crate::port;
use crate::served::{Abandoning, Decision, Held, LARGEST_PACKET, Reply, thread_for};
use crate::session::{
    self, Ask, Asked, Attachment, Clear, Closed, Established, Figures, Received, Request, Tuning,
};
use crate::switch::LinkKey;

type Paclen = Bounded<1, LARGEST_PACKET>;

const LONGEST: Paclen = Paclen::new(LARGEST_PACKET).unwrap();

const PATIENCE: Duration = Duration::from_secs(3600);

pub(crate) trait Loops: Setting {
    const IDLE: Self::Name;
    const PACLEN: Self::Name;

    fn idle(&self) -> Option<Option<Duration>>;
    fn paclen(&self) -> Option<Paclen>;
    fn idles(idle: Option<Duration>) -> Self;
    fn cuts(paclen: Paclen) -> Self;

    fn reset_as(_cause: ResetCause, _diagnostic: u8) -> session::Reset {
        session::Reset::Remote
    }

    fn every_pid(&self) -> bool {
        false
    }
}

macro_rules! loops {
    ($($protocol:ident { $($own:tt)* })*) => {$(
        impl Loops for $protocol::wire::Setting {
            const IDLE: Self::Name = $protocol::wire::OptionName::Idle;
            const PACLEN: Self::Name = $protocol::wire::OptionName::Paclen;

            fn idle(&self) -> Option<Option<Duration>> {
                if let Self::Idle(idle) = self { Some(*idle) } else { None }
            }

            fn paclen(&self) -> Option<Paclen> {
                if let Self::Paclen(paclen) = self {
                    Paclen::new(paclen.get().min(LARGEST_PACKET))
                } else {
                    None
                }
            }

            fn idles(idle: Option<Duration>) -> Self {
                Self::Idle(idle)
            }

            fn cuts(paclen: Paclen) -> Self {
                Self::Paclen(paclen.into())
            }

            $($own)*
        }
    )*};
}

loops! {
    ax25 {
        fn every_pid(&self) -> bool {
            *self == Self::EveryPid(true)
        }
    }
    netrom {}
    rose {
        fn reset_as(cause: ResetCause, diagnostic: u8) -> session::Reset {
            session::Reset::Rose { cause, diagnostic }
        }
    }
}

/// Serve a call to one of this station's own addresses.
///
/// Returns the caller's end of it.  The call is offered to whoever
/// listens for `destination`, the address dialled; when nobody does, the
/// session is told [`Closed::NoRoute`] and no thread is left behind.
pub(crate) fn serve(
    listeners: &Listeners,
    (source, destination): (station::Id, station::Id),
    asked: Settings<ax25::wire::Setting>,
) -> session::Session {
    let (ours, caller) = session::attach();
    let key = LinkKey { port: port::LOCAL, remote: source, local: destination };
    hand_over(listeners, ours, destination, Closed::Normal, asked, |held| Incoming::Held {
        key,
        mode: None,
        via: vec![],
        modulus: urf_protocol::ax25::Modulus::Mod128,
        held,
        through: None,
    });
    caller
}

/// Join a caller whose near end we already hold to whoever listens for
/// `dialled`.
///
/// The router holds a circuit's caller end before it knows where the
/// circuit goes, so it hands that end over rather than being given one
/// back.  Nobody listening means the caller is told
/// [`Closed::NoRoute`] and no thread is left behind.
pub(crate) fn hand_over<S: Loops + Send + 'static>(
    listeners: &Listeners,
    ours: Attachment,
    dialled: impl std::fmt::Display,
    refused: Closed,
    asked: Settings<S>,
    call: impl FnOnce(Held<S>) -> Incoming,
) {
    let (held, ringing) = Ringing::new(ours, dialled, refused, asked);
    match listeners.offer(call(held)) {
        Ok(()) => ringing.start(None),
        Err(why) => ringing.not_taken(why),
    }
}

pub(crate) fn hold_for<S: Loops + Send + 'static>(
    ours: Attachment,
    theirs: Attachment,
    dialled: impl std::fmt::Display,
    refused: Closed,
    asked: Settings<S>,
) -> Held<S> {
    let (held, ringing) = Ringing::new(ours, dialled, refused, asked);
    ringing.start(Some(theirs));
    held
}

struct Ringing<S> {
    caller: Attachment,
    dialled: String,
    refused: Closed,
    asked: Settings<S>,
    decided: crossbeam_channel::Receiver<Decision<S>>,
    abandoning: Abandoning,
}

impl<S: Loops + Send + 'static> Ringing<S> {
    fn not_taken(self, why: NotTaken) {
        info!(dialled = %self.dialled, ?why, "nobody answers there");
        self.caller.send_closed(match why {
            NotTaken::Refused => Closed::NoRoute,
            NotTaken::Dropped => Closed::Timeout,
        });
    }

    fn new(
        caller: Attachment,
        dialled: impl std::fmt::Display,
        refused: Closed,
        asked: Settings<S>,
    ) -> (Held<S>, Self) {
        let (decide, decided) = crossbeam_channel::bounded(1);
        let (held, abandoning) = Held::new(move |decision| {
            let _ = decide.send(decision);
        });
        let dialled = dialled.to_string();
        (held, Self { caller, dialled, refused, asked, decided, abandoning })
    }

    fn start(self, called: Option<Attachment>) {
        let name = format!("loopback {}", self.dialled);
        let started = thread_for(name, (self, called), |(ringing, called)| ringing.run(called));
        if let Err((why, (ringing, called))) = started {
            ringing.not_started(&why, called);
        }
    }

    fn not_started(self, why: &std::io::Error, called: Option<Attachment>) {
        error!(dialled = %self.dialled, %why, "cannot start a thread for a loopback call");
        let ended = Closed::NoRoom;
        self.abandoning.abandon(ended);
        std::iter::once(self.caller).chain(called).for_each(|end| end.send_closed(ended));
    }

    fn run(self, called: Option<Attachment>) {
        let Self { caller, dialled, refused, asked, decided, abandoning } = self;
        match ring(&caller, &decided) {
            Rung::Accepted(reply, answered, written) => {
                let called = called.unwrap_or_else(|| {
                    let (attachment, callee) = session::attach();
                    reply.send(Some(callee));
                    attachment
                });
                join(End::new(caller, &asked), End::new(called, &answered), written, &dialled);
            }
            Rung::Refused(clear) => caller.send_closed(clear.map_or(refused, Closed::from)),
            Rung::GivenUp(clear) => {
                abandoning.abandon(clear.map_or(Closed::Normal, Closed::from));
                caller.send_closed(Closed::Local);
            }
        }
    }
}

enum Rung<S> {
    Accepted(Reply, Settings<S>, Vec<Received>),
    Refused(Option<Clear>),
    GivenUp(Option<Clear>),
}

fn ring<S: Loops>(
    ours: &Attachment,
    decided: &crossbeam_channel::Receiver<Decision<S>>,
) -> Rung<S> {
    let mut written = Vec::new();
    let full = crossbeam_channel::never();
    loop {
        let requests = if written.len() < session::DOWN_CAPACITY { ours.requests() } else { &full };
        crossbeam_channel::select! {
            recv(decided) -> decision => return match decision {
                Ok(Decision::Accept(reply, settings)) => Rung::Accepted(reply, settings, written),
                Ok(Decision::Refuse(clear)) => Rung::Refused(clear),
                Err(crossbeam_channel::RecvError) => Rung::Refused(None),
            },
            recv(ours.aborts()) -> clear => return Rung::GivenUp(clear.ok().flatten()),
            recv(requests) -> asked => match asked.map(Request::from) {
                Ok(Request::Data { pid, data }) => written.push(Received::Data { pid, data }),
                Ok(Request::Qualified(data)) => written.push(Received::Qualified(data)),
                Ok(Request::Interrupt(interrupting)) => {
                    interrupting.answer(Err(urf::rose::wire::InterruptRefused::NotReady));
                }
                Ok(Request::Reset(resetting)) => {
                    let reset = S::reset_as(resetting.cause, resetting.diagnostic);
                    written.push(Received::Reset(reset));
                    resetting.answer(Ok(()));
                }
                Ok(
                    Request::Flush | Request::Ax25(_) | Request::Netrom(_) | Request::Rose(_),
                ) => {}
                Ok(Request::Disconnect(clear)) => return Rung::GivenUp(clear),
                Err(crossbeam_channel::RecvError) => return Rung::GivenUp(None),
            },
        }
    }
}

struct End {
    attachment: Attachment,
    unread: VecDeque<Received>,
    idle: Option<Duration>,
    paclen: Paclen,
    every_pid: bool,
    kind: Kind,
    reset_as: fn(ResetCause, u8) -> session::Reset,
    used: Instant,
    figures: Figures,
}

impl End {
    fn new<S: Loops>(attachment: Attachment, settings: &[S]) -> Self {
        let unread = VecDeque::from([Received::Connected(Established::Loopback)]);
        let mut end = Self {
            attachment,
            unread,
            idle: None,
            paclen: LONGEST,
            every_pid: settings.iter().any(Loops::every_pid),
            kind: Kind::of(settings),
            reset_as: S::reset_as,
            used: Instant::now(),
            figures: Figures::default(),
        };
        settings.iter().for_each(|setting| end.set(setting));
        if end.kind == Kind::Stream {
            end.reports_its_paclen();
        }
        end
    }

    fn reports_its_paclen(&mut self) {
        self.figures.paclen = Some(self.paclen.into());
        self.figures.effective_packet_size = self.figures.paclen;
    }

    fn set<S: Loops>(&mut self, setting: &S) {
        if let Some(idle) = setting.idle() {
            self.idle = idle;
            self.used = Instant::now();
        }
        if let Some(paclen) = setting.paclen() {
            self.paclen = paclen;
        }
    }

    fn tune<S: Loops>(&mut self, tuning: Tuning<S>) {
        if let Ask::Set(setting) = &tuning.ask {
            self.set(setting);
            self.reports_its_paclen();
            self.attachment.report_figures(self.figures);
        }
        let name = tuning.ask.name();
        let idle = (name == S::IDLE).then(|| S::idles(self.idle));
        tuning.answer(idle.or_else(|| (name == S::PACLEN).then(|| S::cuts(self.paclen))));
    }

    fn take(&mut self, received: Received) {
        self.unread.push_back(received);
        self.used = Instant::now();
        self.figures.frames.heard = Some(self.used);
    }

    fn passes(&mut self, to: &mut Self, request: Request) -> Option<Closed> {
        match request {
            Request::Data { pid, data } => self.writes(to, Received::Data { pid, data }),
            Request::Qualified(data) => self.writes(to, Received::Qualified(data)),
            Request::Flush => {}
            Request::Interrupt(interrupting) => {
                let data = interrupting.data.clone();
                interrupting.answer(Ok(()));
                to.take(Received::Interrupt(data));
            }
            Request::Reset(resetting) => {
                let reset = (self.reset_as)(resetting.cause, resetting.diagnostic);
                resetting.answer(Ok(()));
                to.take(Received::Reset(reset));
            }
            Request::Ax25(tuning) => self.tune(tuning),
            Request::Netrom(tuning) => self.tune(tuning),
            Request::Rose(tuning) => self.tune(tuning),
            Request::Disconnect(clear) => return Some(told(clear)),
        }
        None
    }

    fn writes(&mut self, to: &mut Self, received: Received) {
        self.used = Instant::now();
        self.figures.taken += 1;
        self.figures.acknowledged += 1;
        if self.every_pid && !to.every_pid && !is_text(&received) {
            debug!(?received, "the far end carries one PID; dropped");
            return;
        }
        match (self.kind, received) {
            (Kind::Stream, Received::Data { pid, data }) => {
                for piece in data.chunks(self.paclen.get() as usize) {
                    to.take(Received::Data { pid, data: data.slice_ref(piece) });
                }
            }
            (Kind::Packet | Kind::Stream, received) => to.take(received),
        }
    }

    fn report(&mut self, to: &Self) {
        self.figures.sending.unsent = to.unread.len();
        self.attachment.report_figures(self.figures);
    }

    fn due(&self) -> Option<Instant> {
        self.idle.map(|idle| self.used + idle)
    }

    /// Give this end what it has room for.  False once it is gone,
    /// which is what ends the call.
    fn give(&mut self) -> bool {
        while let Some(received) = self.unread.pop_front() {
            match self.attachment.room() {
                Ok(Some(slot)) => drop(slot.send(received)),
                Ok(None) => {
                    self.unread.push_front(received);
                    break;
                }
                Err(session::Gone) => return false,
            }
        }
        true
    }

    fn reading(&self) -> crossbeam_channel::Receiver<()> {
        if self.unread.is_empty() {
            crossbeam_channel::never()
        } else {
            self.attachment.read().clone()
        }
    }

    fn requests(&self, to: &Self) -> crossbeam_channel::Receiver<Asked> {
        if to.unread.is_empty() || self.attachment.leaving() {
            self.attachment.requests().clone()
        } else {
            crossbeam_channel::never()
        }
    }

    fn finish(self, why: Closed) {
        self.attachment.report_figures(self.figures);
        self.attachment.finish(self.unread.into(), why);
    }
}

fn is_text(received: &Received) -> bool {
    matches!(received, Received::Data { pid: Pid::NoLayer3, .. })
}

/// Pass what each end writes to the other until one of them goes.
fn join(mut a: End, mut b: End, written: Vec<Received>, dialled: &str) {
    written.into_iter().for_each(|received| a.writes(&mut b, received));
    let (why_a, why_b) = loop {
        if !(a.give() && b.give()) {
            break (Closed::Normal, Closed::Normal);
        }
        a.report(&b);
        b.report(&a);
        if let Some(ended) = idled(&a, &b).or_else(|| wait(&mut a, &mut b)) {
            break ended;
        }
    };
    debug!(%dialled, "the loopback is down");
    a.finish(why_a);
    b.finish(why_b);
}

fn idled(a: &End, b: &End) -> Option<(Closed, Closed)> {
    let now = Instant::now();
    let idle = |end: &End| end.due().is_some_and(|due| due <= now);
    let why = |end| if idle(end) { Closed::Idle } else { Closed::Normal };
    (idle(a) || idle(b)).then(|| (why(a), why(b)))
}

fn wait(a: &mut End, b: &mut End) -> Option<(Closed, Closed)> {
    let (from_a, from_b) = (a.requests(b), b.requests(a));
    let (a_reads, b_reads) = (a.reading(), b.reading());
    let due = [a.due(), b.due()].into_iter().flatten().min();
    let patience = due.map_or(PATIENCE, |due| due.saturating_duration_since(Instant::now()));
    crossbeam_channel::select! {
        recv(a.attachment.aborts()) -> clear => Some((Closed::Local, told(clear.ok().flatten()))),
        recv(b.attachment.aborts()) -> clear => Some((told(clear.ok().flatten()), Closed::Local)),
        recv(from_a) -> asked => carry(asked, a, b).map(|why| (Closed::Local, why)),
        recv(from_b) -> asked => carry(asked, b, a).map(|why| (why, Closed::Local)),
        recv(a_reads) -> _ => None,
        recv(b_reads) -> _ => None,
        recv(a.attachment.left()) -> _ => None,
        recv(b.attachment.left()) -> _ => None,
        default(patience) => None,
    }
}

fn told(clear: Option<Clear>) -> Closed {
    clear.map_or(Closed::Normal, Closed::from)
}

/// Pass one request to the far end.
fn carry(
    asked: Result<Asked, crossbeam_channel::RecvError>,
    from: &mut End,
    to: &mut End,
) -> Option<Closed> {
    match asked {
        Ok(asked) => from.passes(to, Request::from(asked)),
        // The session dropped its end without saying goodbye.
        Err(crossbeam_channel::RecvError) => Some(Closed::Normal),
    }
}

#[cfg(test)]
mod tests;
