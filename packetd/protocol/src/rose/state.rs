// SPDX-License-Identifier: MIT

//! One ROSE virtual call, from CALL REQUEST to CLEAR CONFIRMATION.
//!
//! The machine is Linux's (`net/rose/rose_in.c`, `rose_out.c`,
//! `rose_timer.c`), which is the ARRL SDL of X.25 PLP adapted to
//! amateur radio: six states, numbered as there.  Ready (0) is not
//! a call.  A call we place waits in Awaiting Call Accepted (1) on
//! T1; one placed to us is answered at once with CALL ACCEPTED into
//! Data Transfer (3), or held in Deferred Call Acceptance (5) until
//! the session decides.  Data Transfer is modulo 8 with a window,
//! no resequencing: a frame out of turn is not taken, and an N(R)
//! that acknowledges nothing we sent is answered with a reset,
//! Awaiting Reset Confirmation (4) on T2.  A clear, ours for any
//! reason or the far end's, ends in Awaiting Clear Confirmation (2)
//! on T3 or at once.  One timer runs at a time, the state's own (T1,
//! T2, T3, or the acknowledgment hold-back in Data Transfer), and an
//! idle timer clears a silent call when the operator asks for one.
//!
//! Sans-IO: every input returns `Effects`, the packets to send on
//! the neighbor's link, the timers to set, and what to tell the
//! session.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroU8;
use std::time::Duration;

use crate::timers::TimerChange;

use bytes::Bytes;

use super::facility::Facilities;
use super::packet::{Cause, Lci, Packet, PacketBody};
use crate::seq::{Mod8, Seq, Unacknowledged};

/// Modulo-8 sequence numbers.
const MODULUS: u8 = 8;

/// The call's timers, Linux's defaults: T1 200 s, T2 and T3 180 s,
/// the hold-back 5 s, no idle timeout, a window of 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    /// Awaiting CALL ACCEPTED.
    pub t1: Duration,
    /// Awaiting RESET CONFIRMATION.
    pub t2: Duration,
    /// Awaiting CLEAR CONFIRMATION.
    pub t3: Duration,
    /// How long an acknowledgment waits for data to ride on.
    pub hold_back: Duration,
    /// A call silent this long is cleared; none, never.
    pub idle: Option<Duration>,
    /// Frames unacknowledged at once.
    pub window: Window,
}

/// How many frames a call may have unacknowledged at once: one to
/// seven, the modulus leaving no room for an eighth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Window(NonZeroU8);

impl Window {
    /// Seven, the most the modulus allows.
    pub const MAX: Self = Self(NonZeroU8::new(MODULUS - 1).unwrap());

    /// `frames` as a window, while it is one to seven.
    pub const fn new(frames: u8) -> Option<Self> {
        match NonZeroU8::new(frames) {
            Some(frames) if frames.get() < MODULUS => Some(Self(frames)),
            _ => None,
        }
    }

    /// How many frames.
    pub const fn get(self) -> u8 {
        self.0.get()
    }
}

impl From<Window> for NonZeroU8 {
    fn from(window: Window) -> Self {
        window.0
    }
}

impl Default for Params {
    fn default() -> Self {
        Self {
            t1: Duration::from_secs(200),
            t2: Duration::from_secs(180),
            t3: Duration::from_secs(180),
            hold_back: Duration::from_secs(5),
            idle: None,
            window: Window::MAX,
        }
    }
}

/// The six states, numbered as Linux numbers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 0: no call; the machine is done.
    Ready,
    /// 1: our CALL REQUEST is out, T1 runs.
    AwaitingCallAccepted,
    /// 2: our CLEAR REQUEST is out, T3 runs.
    AwaitingClearConfirmation,
    /// 3: data both ways.
    DataTransfer,
    /// 4: our RESET REQUEST is out, T2 runs.
    AwaitingResetConfirmation,
    /// 5: a call to us the session has not yet answered.
    DeferredCallAcceptance,
}

/// At most one change per timer: the state's own timer, and the idle
/// timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Timers {
    /// T1, T2, T3 or the hold-back, whichever the state uses.
    pub timer: Option<TimerChange>,
    /// The idle timer.
    pub idle: Option<TimerChange>,
}

/// Why a call is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// The far end cleared our request before taking it.
    Refused {
        /// Why.
        cause: Cause,
        /// The diagnostic code.
        diagnostic: u8,
    },
    /// The far end cleared the call.
    Peer {
        /// Why.
        cause: Cause,
        /// The diagnostic code.
        diagnostic: u8,
    },
    /// We cleared it, and the far end confirmed.
    Local,
    /// T3 ran out on our clear, or T1 or T2 on what came before it.
    Timeout,
}

impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { cause, diagnostic } => {
                write!(f, "refused ({cause:?}, diagnostic {diagnostic})")
            }
            Self::Peer { cause, diagnostic } => {
                write!(
                    f,
                    "cleared by the far end ({cause:?}, diagnostic {diagnostic})"
                )
            }
            Self::Local => f.write_str("cleared"),
            Self::Timeout => f.write_str("timed out"),
        }
    }
}

/// What the session is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indication {
    /// Our call was accepted.
    Connected,
    /// Data from the far end, in order.
    Data {
        /// The data.
        data: Bytes,
        /// The Q bit: qualified data.
        qualified: bool,
        /// The M bit: more of the same message follows.
        more: bool,
    },
    /// The call is gone.
    Closed(Closed),
}

/// What a transition produces.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[must_use = "ignoring effects loses packets and timer changes"]
pub struct Effects {
    /// The packets to send.
    pub transmit: Vec<Packet>,
    /// The timers to start and stop.
    pub timers: Timers,
    /// What the session is told.
    pub indications: Vec<Indication>,
}

impl Effects {
    fn tell(&mut self, indication: Indication) {
        self.indications.push(indication);
    }
}

/// A virtual call.
///
/// The four booleans are independent flags, each set and cleared by
/// its own event (an acknowledgment owed, the peer busy, this end
/// busy, the session's goodbye pending); none is a state of another,
/// so they are not an enum.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct Call {
    lci: Lci,
    state: State,
    params: Params,
    facilities: Facilities,
    /// What is out: V(A) to V(S) and the pieces between them.
    window: Unacknowledged<Mod8, (Bytes, bool)>,
    /// V(R), and V(L): the last N(R) we sent.
    vr: Seq<Mod8>,
    vl: Seq<Mod8>,
    ack_pending: bool,
    peer_busy: bool,
    own_busy: bool,
    /// REJ-driven resends in a row with nothing acknowledged since.
    rejects: u8,
    /// Data the window has not yet taken.
    outbox: VecDeque<(Bytes, bool)>,
    /// The session has said goodbye and the CLEAR REQUEST is waiting
    /// on what it wrote; see `goodbye`.
    goodbye: bool,
}

impl Call {
    /// Place a call on `lci`: CALL REQUEST goes, T1 runs.
    pub fn request(lci: Lci, facilities: Facilities, params: Params) -> (Self, Effects) {
        let call = Self::new(lci, facilities, params, State::AwaitingCallAccepted);
        let mut out = Effects::default();
        out.transmit.push(call.packet(PacketBody::CallRequest {
            dest: call.facilities.called.address,
            src: call.facilities.calling.address,
            facilities: Bytes::from(call.facilities.encode()),
        }));
        out.timers.timer = Some(TimerChange::Start(call.params.t1));
        (call, out)
    }

    /// A call placed to us on `lci`: taken at once with CALL ACCEPTED
    /// into Data Transfer, or held for `accept` or `refuse` when
    /// `defer`.
    pub fn incoming(
        lci: Lci,
        facilities: Facilities,
        params: Params,
        defer: bool,
    ) -> (Self, Effects) {
        if defer {
            let call = Self::new(lci, facilities, params, State::DeferredCallAcceptance);
            return (call, Effects::default());
        }
        let call = Self::new(lci, facilities, params, State::DataTransfer);
        let mut out = Effects::default();
        out.transmit.push(call.packet(PacketBody::CallAccepted));
        out.timers.idle = call.idle_start();
        (call, out)
    }

    fn new(lci: Lci, facilities: Facilities, params: Params, state: State) -> Self {
        let window =
            Unacknowledged::new(Mod8, params.window.into()).expect("a window is one to seven");
        Self {
            lci,
            state,
            params,
            facilities,
            window,
            vr: Seq::zero(Mod8),
            vl: Seq::zero(Mod8),
            ack_pending: false,
            rejects: 0,
            peer_busy: false,
            own_busy: false,
            outbox: VecDeque::new(),
            goodbye: false,
        }
    }

    /// The channel this call is on.
    pub fn lci(&self) -> Lci {
        self.lci
    }

    /// Where the call is.
    pub fn state(&self) -> State {
        self.state
    }

    /// Who is called and who calls.
    pub fn facilities(&self) -> &Facilities {
        &self.facilities
    }

    /// Whether the call is over.
    pub fn is_closed(&self) -> bool {
        self.state == State::Ready
    }

    /// Pieces waiting for the window.
    pub fn queued(&self) -> usize {
        self.outbox.len()
    }

    /// Take a deferred call: CALL ACCEPTED, into Data Transfer.
    pub fn accept(&mut self) -> Effects {
        let mut out = Effects::default();
        if self.state != State::DeferredCallAcceptance {
            return out;
        }
        self.state = State::DataTransfer;
        self.zero();
        out.transmit.push(self.packet(PacketBody::CallAccepted));
        out.timers.idle = self.idle_start();
        self.kick(&mut out);
        out
    }

    /// The session has said goodbye: the CLEAR REQUEST waits on what
    /// the session wrote, and goes when the far end has acknowledged
    /// it all.
    ///
    /// X.25 clears an SVC abruptly and says undelivered data may go
    /// with it, which is why the D bit exists; the session interface
    /// promises instead that a goodbye follows what was written, as it
    /// does on an AX.25 link and a NET/ROM circuit, and a client
    /// cannot see which of the three it is on.  What bounds the wait
    /// is what bounds the rest of the call, PLP not retransmitting
    /// data itself: the idle timer where the operator set one, and the
    /// restart when the link comes back.
    pub fn goodbye(&mut self) -> Effects {
        if self.state == State::DataTransfer && self.owed() > 0 {
            self.goodbye = true;
            return Effects::default();
        }
        self.clear(Cause::DteOriginated, 0)
    }

    /// What the far end has yet to acknowledge, queued and sent alike.
    fn owed(&self) -> usize {
        self.outbox.len() + usize::from(self.window.outstanding())
    }

    /// Refuse a deferred call, or clear one, for `cause`: CLEAR
    /// REQUEST goes, T3 runs, and what is queued is dropped.
    pub fn clear(&mut self, cause: Cause, diagnostic: u8) -> Effects {
        let mut out = Effects::default();
        self.clear_now(cause, diagnostic, &mut out);
        out
    }

    fn clear_now(&mut self, cause: Cause, diagnostic: u8, out: &mut Effects) {
        match self.state {
            State::Ready | State::AwaitingClearConfirmation => return,
            _ => {}
        }
        self.outbox.clear();
        self.window.restart();
        self.goodbye = false;
        self.state = State::AwaitingClearConfirmation;
        out.transmit.push(self.packet(PacketBody::ClearRequest {
            cause,
            diagnostic,
            facilities: Bytes::new(),
        }));
        out.timers.timer = Some(TimerChange::Start(self.params.t3));
        out.timers.idle = Some(TimerChange::Stop);
    }

    /// Data to send, in one packet when it fits: queued, and sent
    /// while the window has room and the far end is not busy.
    pub fn send(&mut self, data: Bytes, qualified: bool) -> Effects {
        let mut out = Effects::default();
        if self.goodbye
            || self.state == State::Ready
            || self.state == State::AwaitingClearConfirmation
        {
            return out;
        }
        self.outbox.push_back((data, qualified));
        self.kick(&mut out);
        out
    }

    /// Whether the session has room: none, and the far end is told
    /// RNR; room again, and it is told RR.
    pub fn room(&mut self, has_room: bool) -> Effects {
        let mut out = Effects::default();
        if self.state != State::DataTransfer || self.own_busy == !has_room {
            return out;
        }
        self.own_busy = !has_room;
        // Linux says RR on the heartbeat once the buffer drains, and
        // RNR only when an acknowledgment is due; we say both at once.
        self.enquiry_response(&mut out);
        out.timers.timer = Some(TimerChange::Stop);
        out
    }

    /// A packet on this call's channel.
    pub fn on_packet(&mut self, packet: &Packet) -> Effects {
        let mut out = Effects::default();
        match self.state {
            State::Ready => return out,
            State::AwaitingCallAccepted => match &packet.body {
                PacketBody::CallAccepted => {
                    self.state = State::DataTransfer;
                    self.zero();
                    out.timers.timer = Some(TimerChange::Stop);
                    out.timers.idle = self.idle_start();
                    out.tell(Indication::Connected);
                }
                PacketBody::ClearRequest {
                    cause, diagnostic, ..
                } => {
                    self.confirm_clear(&mut out);
                    self.end(
                        &mut out,
                        Closed::Refused {
                            cause: *cause,
                            diagnostic: *diagnostic,
                        },
                    );
                }
                _ => {}
            },
            State::AwaitingClearConfirmation => match &packet.body {
                PacketBody::ClearRequest { .. } => {
                    self.confirm_clear(&mut out);
                    self.end(&mut out, Closed::Local);
                }
                PacketBody::ClearConfirmation => self.end(&mut out, Closed::Local),
                _ => {}
            },
            State::DataTransfer => self.on_data_transfer(packet, &mut out),
            State::AwaitingResetConfirmation => match &packet.body {
                PacketBody::ResetRequest { .. } => {
                    out.transmit
                        .push(self.packet(PacketBody::ResetConfirmation));
                    self.reset_done(&mut out);
                }
                PacketBody::ResetConfirmation => self.reset_done(&mut out),
                PacketBody::ClearRequest {
                    cause, diagnostic, ..
                } => {
                    self.confirm_clear(&mut out);
                    self.end(
                        &mut out,
                        Closed::Peer {
                            cause: *cause,
                            diagnostic: *diagnostic,
                        },
                    );
                }
                _ => {}
            },
            State::DeferredCallAcceptance => {
                if let PacketBody::ClearRequest {
                    cause, diagnostic, ..
                } = &packet.body
                {
                    self.confirm_clear(&mut out);
                    self.end(
                        &mut out,
                        Closed::Peer {
                            cause: *cause,
                            diagnostic: *diagnostic,
                        },
                    );
                }
            }
        }
        self.kick(&mut out);
        if self.goodbye && self.owed() == 0 {
            self.clear_now(Cause::DteOriginated, 0, &mut out);
        }
        out
    }

    fn on_data_transfer(&mut self, packet: &Packet, out: &mut Effects) {
        match &packet.body {
            PacketBody::ResetRequest { .. } => {
                out.transmit
                    .push(self.packet(PacketBody::ResetConfirmation));
                self.zero();
                self.requeue();
                out.timers.timer = Some(TimerChange::Stop);
                out.timers.idle = self.idle_start();
            }
            PacketBody::ClearRequest {
                cause, diagnostic, ..
            } => {
                self.confirm_clear(out);
                self.end(
                    out,
                    Closed::Peer {
                        cause: *cause,
                        diagnostic: *diagnostic,
                    },
                );
            }
            PacketBody::Rr { nr } | PacketBody::Rnr { nr } | PacketBody::Rej { nr } => {
                match self.window.acknowledge(*nr) {
                    Err(_) => {
                        self.reset(out);
                        return;
                    }
                    Ok(0) => {}
                    Ok(_) => self.rejects = 0,
                }
                match &packet.body {
                    PacketBody::Rnr { .. } => self.peer_busy = true,
                    PacketBody::Rej { .. } => {
                        // Everything unacknowledged again, at once.  A
                        // far end that rejects every resend would have
                        // that go on for ever (the class of
                        // linux-netdev/mod-orphan PR 8); ROSE has no
                        // timer that resends data, so what bounds it
                        // is a reset, as an N(R) that acknowledges
                        // nothing is: after a reject for every number
                        // the modulus has with nothing acknowledged
                        // since, the far end is not following the
                        // sequence at all (ukza-1nl.27).
                        if self.rejects >= MODULUS {
                            self.reset(out);
                            return;
                        }
                        self.rejects += 1;
                        self.peer_busy = false;
                        self.requeue();
                    }
                    _ => self.peer_busy = false,
                }
            }
            PacketBody::Data {
                ns,
                nr,
                q,
                more,
                data,
            } => {
                self.peer_busy = false;
                if self.window.acknowledge(*nr).is_err() {
                    self.reset(out);
                    return;
                }
                if *ns == self.vr {
                    out.timers.idle = self.idle_start();
                    self.vr = self.vr.next();
                    out.tell(Indication::Data {
                        data: data.clone(),
                        qualified: *q,
                        more: *more,
                    });
                }
                // The window full is acknowledged now; else the
                // acknowledgment waits for data to ride on.
                if self.vr.distance_from(self.vl) == self.params.window.get() {
                    self.enquiry_response(out);
                    out.timers.timer = Some(TimerChange::Stop);
                } else {
                    self.ack_pending = true;
                    out.timers.timer = Some(TimerChange::Start(self.params.hold_back));
                }
            }
            _ => {}
        }
    }

    /// The state's timer ran out: T1 or T2, and the call is cleared;
    /// T3, and it is gone; the hold-back, and the acknowledgment goes.
    pub fn timer_expired(&mut self) -> Effects {
        let mut out = Effects::default();
        match self.state {
            State::AwaitingCallAccepted | State::AwaitingResetConfirmation => {
                self.outbox.clear();
                self.window.restart();
                self.state = State::AwaitingClearConfirmation;
                out.transmit.push(self.packet(PacketBody::ClearRequest {
                    cause: Cause::DteOriginated,
                    diagnostic: 0,
                    facilities: Bytes::new(),
                }));
                out.timers.timer = Some(TimerChange::Start(self.params.t3));
            }
            State::AwaitingClearConfirmation => self.end(&mut out, Closed::Timeout),
            State::DataTransfer => {
                if self.ack_pending {
                    self.enquiry_response(&mut out);
                }
            }
            State::Ready | State::DeferredCallAcceptance => {}
        }
        out
    }

    /// The idle timer ran out: the call is cleared.
    pub fn idle_expired(&mut self) -> Effects {
        self.clear(Cause::DteOriginated, 0)
    }

    // --- the SDL's boxes ---

    /// Send from the outbox while the window has room and the far
    /// end is not busy (Linux rose_kick).
    fn kick(&mut self, out: &mut Effects) {
        if self.state != State::DataTransfer
            || self.peer_busy
            || self.outbox.is_empty()
            || self.window.is_full()
        {
            return;
        }
        while let Some((data, qualified)) = self.outbox.pop_front() {
            let ns = match self.window.send((data.clone(), qualified)) {
                Ok(ns) => ns,
                Err((data, qualified)) => {
                    self.outbox.push_front((data, qualified));
                    break;
                }
            };
            out.transmit.push(self.packet(PacketBody::Data {
                ns,
                nr: self.vr,
                q: qualified,
                more: false,
                data,
            }));
        }
        out.timers.idle = self.idle_start();
        self.vl = self.vr;
        if self.ack_pending {
            self.ack_pending = false;
            out.timers.timer = Some(TimerChange::Stop);
        }
    }

    /// RR, or RNR while we have no room, at V(R) (rose_enquiry_response).
    fn enquiry_response(&mut self, out: &mut Effects) {
        let nr = self.vr;
        out.transmit.push(self.packet(if self.own_busy {
            PacketBody::Rnr { nr }
        } else {
            PacketBody::Rr { nr }
        }));
        self.vl = self.vr;
        self.ack_pending = false;
    }

    /// What was sent and not acknowledged goes again from V(A)
    /// (rose_requeue_frames).
    fn requeue(&mut self) {
        let mut again = self.window.withdraw();
        again.append(&mut self.outbox);
        self.outbox = again;
    }

    /// An N(R) that acknowledges nothing: RESET REQUEST, T2.
    fn reset(&mut self, out: &mut Effects) {
        out.transmit.push(self.packet(PacketBody::ResetRequest {
            cause: Cause::DteOriginated,
            diagnostic: 0,
        }));
        self.zero();
        self.requeue();
        self.state = State::AwaitingResetConfirmation;
        out.timers.timer = Some(TimerChange::Start(self.params.t2));
        out.timers.idle = Some(TimerChange::Stop);
    }

    /// The reset is confirmed either way: back to Data Transfer.
    fn reset_done(&mut self, out: &mut Effects) {
        self.zero();
        self.requeue();
        self.state = State::DataTransfer;
        out.timers.timer = Some(TimerChange::Stop);
        out.timers.idle = self.idle_start();
    }

    fn confirm_clear(&mut self, out: &mut Effects) {
        out.transmit
            .push(self.packet(PacketBody::ClearConfirmation));
    }

    /// The call is over: no timers, nothing queued, the session told.
    fn end(&mut self, out: &mut Effects, why: Closed) {
        self.state = State::Ready;
        self.outbox.clear();
        self.window.restart();
        out.timers.timer = Some(TimerChange::Stop);
        out.timers.idle = Some(TimerChange::Stop);
        out.tell(Indication::Closed(why));
    }

    fn zero(&mut self) {
        self.rejects = 0;
        self.window.restart();
        self.vr = Seq::zero(Mod8);
        self.vl = Seq::zero(Mod8);
        self.ack_pending = false;
        self.peer_busy = false;
        self.own_busy = false;
    }

    fn idle_start(&self) -> Option<TimerChange> {
        self.params.idle.map(TimerChange::Start)
    }

    fn packet(&self, body: PacketBody) -> Packet {
        Packet {
            lci: self.lci,
            body,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rose::address::RoseAddress;

    fn seq(value: u8) -> Seq<Mod8> {
        Seq::at(value).unwrap()
    }
    use crate::rose::facility::Party;
    use crate::station;

    fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    fn facilities() -> Facilities {
        Facilities {
            called: Party {
                address: RoseAddress::parse_str("2080931214").unwrap(),
                call: id("VK2DOT"),
                digis: vec![],
            },
            calling: Party {
                address: RoseAddress::parse_str("2080123456").unwrap(),
                call: id("N7LEM"),
                digis: vec![],
            },
            rand: None,
            failed: None,
        }
    }

    fn lci(n: u16) -> Lci {
        Lci::try_from(n).unwrap()
    }

    /// The packets of `effects` given to `to`, and what that produced.
    fn deliver(effects: &Effects, to: &mut Call) -> Effects {
        let mut all = Effects::default();
        for packet in &effects.transmit {
            let out = to.on_packet(packet);
            all.transmit.extend(out.transmit);
            all.indications.extend(out.indications);
            if out.timers.timer.is_some() {
                all.timers.timer = out.timers.timer;
            }
            if out.timers.idle.is_some() {
                all.timers.idle = out.timers.idle;
            }
        }
        all
    }

    /// A call placed by A and taken by B at once.
    fn connected() -> (Call, Call) {
        connected_with(Params::default())
    }

    fn connected_with(params: Params) -> (Call, Call) {
        let (mut a, asked) = Call::request(lci(1), facilities(), params);
        assert_eq!(a.state(), State::AwaitingCallAccepted);
        assert_eq!(
            asked.timers.timer,
            Some(TimerChange::Start(Duration::from_secs(200)))
        );
        let PacketBody::CallRequest {
            facilities: fac, ..
        } = &asked.transmit[0].body
        else {
            panic!("a CALL REQUEST");
        };
        let (parsed, _) = Facilities::parse(fac).unwrap();
        let (mut b, accepted) = Call::incoming(lci(1), parsed, params, false);
        assert_eq!(b.state(), State::DataTransfer);
        assert_eq!(accepted.transmit[0].body, PacketBody::CallAccepted);
        let up = deliver(&accepted, &mut a);
        assert_eq!(up.indications, vec![Indication::Connected]);
        assert_eq!(up.timers.timer, Some(TimerChange::Stop));
        assert_eq!(a.state(), State::DataTransfer);
        let _ = &mut b;
        (a, b)
    }

    #[test]
    fn a_call_is_placed_taken_spoken_on_and_cleared() {
        let (mut a, mut b) = connected();

        // A sends; B takes it in order and owes an acknowledgment on
        // the hold-back; B's answer acknowledges it.
        let sent = a.send(Bytes::from_static(b"hello"), false);
        assert_eq!(
            sent.transmit[0].body,
            PacketBody::Data {
                ns: seq(0),
                nr: seq(0),
                q: false,
                more: false,
                data: Bytes::from_static(b"hello")
            }
        );
        let heard = deliver(&sent, &mut b);
        assert_eq!(
            heard.indications,
            vec![Indication::Data {
                data: Bytes::from_static(b"hello"),
                qualified: false,
                more: false
            }]
        );
        assert!(heard.transmit.is_empty(), "the acknowledgment waits");
        assert_eq!(
            heard.timers.timer,
            Some(TimerChange::Start(Duration::from_secs(5)))
        );
        let reply = b.send(Bytes::from_static(b"hi"), false);
        assert_eq!(
            reply.transmit[0].body,
            PacketBody::Data {
                ns: seq(0),
                nr: seq(1),
                q: false,
                more: false,
                data: Bytes::from_static(b"hi")
            }
        );
        assert_eq!(
            reply.timers.timer,
            Some(TimerChange::Stop),
            "nothing owed now"
        );
        let heard = deliver(&reply, &mut a);
        assert_eq!(heard.indications.len(), 1);
        assert_eq!(a.window.va().value(), 1, "hello is acknowledged");

        // The hold-back runs out at A: RR goes.
        let ack = a.timer_expired();
        assert_eq!(ack.transmit[0].body, PacketBody::Rr { nr: seq(1) });
        let _ = deliver(&ack, &mut b);
        assert_eq!(b.window.va().value(), 1);

        // A clears; B confirms and is told; A is told on the confirmation.
        let clearing = a.clear(Cause::DteOriginated, 0);
        assert_eq!(a.state(), State::AwaitingClearConfirmation);
        assert_eq!(
            clearing.timers.timer,
            Some(TimerChange::Start(Duration::from_secs(180)))
        );
        let confirmed = deliver(&clearing, &mut b);
        assert_eq!(confirmed.transmit[0].body, PacketBody::ClearConfirmation);
        assert_eq!(
            confirmed.indications,
            vec![Indication::Closed(Closed::Peer {
                cause: Cause::DteOriginated,
                diagnostic: 0
            })]
        );
        assert!(b.is_closed());
        let done = deliver(&confirmed, &mut a);
        assert_eq!(done.indications, vec![Indication::Closed(Closed::Local)]);
        assert_eq!(done.timers.timer, Some(TimerChange::Stop));
        assert!(a.is_closed());
    }

    #[test]
    fn a_goodbye_waits_for_what_the_session_wrote_to_be_acknowledged() {
        let (mut a, mut b) = connected();
        let sent = a.send(Bytes::from_static(b"73"), false);
        assert!(matches!(
            sent.transmit[0].body,
            PacketBody::Data { ns, .. } if ns.value() == 0
        ));
        let heard = deliver(&sent, &mut b);
        assert_eq!(
            heard.indications,
            vec![Indication::Data {
                data: Bytes::from_static(b"73"),
                qualified: false,
                more: false
            }]
        );

        // The session hangs up with the far end yet to acknowledge it.
        let goodbye = a.goodbye();
        assert!(
            goodbye.transmit.is_empty(),
            "the CLEAR REQUEST waits: {goodbye:?}"
        );
        assert_eq!(a.state(), State::DataTransfer);

        // What the session writes after its goodbye is not taken, or
        // the clear would wait on it for ever.
        let after = a.send(Bytes::from_static(b"and one more thing"), false);
        assert!(after.transmit.is_empty(), "{after:?}");

        // The acknowledgment arrives and the clear goes on it.
        let ack = b.timer_expired();
        assert_eq!(ack.transmit[0].body, PacketBody::Rr { nr: seq(1) });
        let clearing = deliver(&ack, &mut a);
        assert_eq!(
            clearing.transmit[0].body,
            PacketBody::ClearRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0,
                facilities: Bytes::new(),
            }
        );
        assert_eq!(a.state(), State::AwaitingClearConfirmation);
        assert_eq!(
            clearing.timers.timer,
            Some(TimerChange::Start(Duration::from_secs(180)))
        );
    }

    #[test]
    fn a_window_is_one_to_seven_frames() {
        assert_eq!(Window::new(1).map(Window::get), Some(1));
        assert_eq!(Window::new(7), Some(Window::MAX));
        assert_eq!(Window::new(0), None);
        assert_eq!(Window::new(8), None, "modulo 8 leaves no room for eight");
        assert_eq!(Params::default().window, Window::MAX);
    }

    #[test]
    fn a_reject_for_every_resend_is_a_reset_after_a_windowful_of_them() {
        // The class of linux-netdev/mod-orphan PR 8, on the ROSE REJ:
        // a far end that rejects every resend would otherwise have
        // the call resend for ever.  ROSE has no timer that resends
        // data, so what bounds it is a reset, as an N(R) that
        // acknowledges nothing is: after as many rejects as the
        // modulus has numbers with no progress, the far end is not
        // following the sequence at all (ukza-1nl.27).
        let (mut a, _b) = connected_with(Params::default());
        let _ = a.send(Bytes::from_static(b"one"), false);
        let _ = a.send(Bytes::from_static(b"two"), false);
        let reject = Packet {
            lci: lci(1),
            body: PacketBody::Rej { nr: seq(0) },
        };
        for _ in 0..MODULUS {
            let out = a.on_packet(&reject);
            assert_eq!(out.transmit.len(), 2, "sent again at once");
            assert_eq!(a.state(), State::DataTransfer);
        }
        let out = a.on_packet(&reject);
        assert!(matches!(
            out.transmit[0].body,
            PacketBody::ResetRequest { .. }
        ));
        assert_eq!(a.state(), State::AwaitingResetConfirmation);
    }

    #[test]
    fn a_goodbye_waits_for_the_window_to_hand_over_what_it_holds() {
        let (mut a, mut b) = connected_with(Params {
            window: Window::new(1).unwrap(),
            ..Params::default()
        });
        let first = a.send(Bytes::from_static(b"one"), false);
        assert_eq!(first.transmit.len(), 1, "the window holds one");
        let second = a.send(Bytes::from_static(b"two"), false);
        assert!(second.transmit.is_empty(), "the second waits its turn");

        let goodbye = a.goodbye();
        assert!(goodbye.transmit.is_empty(), "{goodbye:?}");

        // The first is acknowledged, so the second goes, and only when
        // that is acknowledged too does the clear go.  A window of one
        // is full on one packet, so the acknowledgment goes at once
        // rather than waiting for data to ride on.
        let ack = deliver(&first, &mut b);
        assert_eq!(ack.transmit[0].body, PacketBody::Rr { nr: seq(1) });
        let next = deliver(&ack, &mut a);
        assert_eq!(
            next.transmit[0].body,
            PacketBody::Data {
                ns: seq(1),
                nr: seq(0),
                q: false,
                more: false,
                data: Bytes::from_static(b"two")
            },
            "what the window held goes before the clear"
        );
        assert_eq!(next.transmit.len(), 1, "and the clear is not with it");
        let told = deliver(&next, &mut b);
        assert_eq!(
            told.indications,
            vec![Indication::Data {
                data: Bytes::from_static(b"two"),
                qualified: false,
                more: false
            }]
        );
        let clearing = deliver(&told, &mut a);
        assert_eq!(
            clearing.transmit[0].body,
            PacketBody::ClearRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0,
                facilities: Bytes::new(),
            }
        );
    }

    #[test]
    fn a_goodbye_with_nothing_owed_clears_at_once() {
        let (mut a, _b) = connected();
        let clearing = a.goodbye();
        assert_eq!(
            clearing.transmit[0].body,
            PacketBody::ClearRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0,
                facilities: Bytes::new(),
            }
        );
        assert_eq!(a.state(), State::AwaitingClearConfirmation);
    }

    #[test]
    fn the_window_holds_and_the_far_ends_rnr_stops_sending() {
        let (mut a, mut b) = connected();
        let mut all = Effects::default();
        for i in 0..9u8 {
            let out = a.send(Bytes::from(vec![i]), false);
            all.transmit.extend(out.transmit);
        }
        assert_eq!(all.transmit.len(), 7, "the window is seven");
        assert_eq!(a.queued(), 2);
        // B has no room: RNR; A learns it and sends nothing more when
        // acknowledged.
        let heard = deliver(&all, &mut b);
        assert_eq!(
            heard.transmit.last().unwrap().body,
            PacketBody::Rr { nr: seq(7) },
            "the window full is acknowledged at once"
        );
        let busy = b.room(false);
        assert_eq!(busy.transmit[0].body, PacketBody::Rnr { nr: seq(7) });
        let heard = deliver(&busy, &mut a);
        assert!(
            heard.transmit.is_empty(),
            "nothing goes while the far end is busy"
        );
        let _ = deliver(&heard, &mut b);
        let free = b.room(true);
        assert_eq!(free.transmit[0].body, PacketBody::Rr { nr: seq(7) });
        let heard = deliver(&free, &mut a);
        assert_eq!(heard.transmit.len(), 2, "the rest goes");
        assert_eq!(a.queued(), 0);
    }

    #[test]
    fn a_frame_out_of_turn_is_not_taken_and_a_bad_nr_resets_the_call() {
        let (mut a, mut b) = connected();
        let ahead = Packet {
            lci: lci(1),
            body: PacketBody::Data {
                ns: seq(3),
                nr: seq(0),
                q: false,
                more: false,
                data: Bytes::from_static(b"x"),
            },
        };
        let out = b.on_packet(&ahead);
        assert!(out.indications.is_empty());
        assert_eq!(b.vr.value(), 0);

        // An N(R) that acknowledges nothing A sent: reset, confirmed by
        // B, and both are back at zero.
        let bad = Packet {
            lci: lci(1),
            body: PacketBody::Rr { nr: seq(5) },
        };
        let resetting = a.on_packet(&bad);
        assert_eq!(a.state(), State::AwaitingResetConfirmation);
        assert!(matches!(
            resetting.transmit[0].body,
            PacketBody::ResetRequest { .. }
        ));
        assert_eq!(
            resetting.timers.timer,
            Some(TimerChange::Start(Duration::from_secs(180)))
        );
        let confirmed = deliver(&resetting, &mut b);
        assert_eq!(confirmed.transmit[0].body, PacketBody::ResetConfirmation);
        let _ = deliver(&confirmed, &mut a);
        assert_eq!(a.state(), State::DataTransfer);
        assert_eq!(
            (a.window.vs().value(), a.vr.value(), a.window.va().value()),
            (0, 0, 0)
        );
    }

    #[test]
    fn t1_and_then_t3_give_a_call_nobody_answers_up() {
        let (mut a, _) = Call::request(lci(9), facilities(), Params::default());
        let cleared = a.timer_expired();
        assert_eq!(a.state(), State::AwaitingClearConfirmation);
        assert!(matches!(
            cleared.transmit[0].body,
            PacketBody::ClearRequest { .. }
        ));
        let gone = a.timer_expired();
        assert_eq!(gone.indications, vec![Indication::Closed(Closed::Timeout)]);
        assert!(a.is_closed());
    }

    #[test]
    fn a_deferred_call_is_taken_or_refused_by_the_session() {
        let (mut b, none) = Call::incoming(lci(2), facilities(), Params::default(), true);
        assert_eq!(b.state(), State::DeferredCallAcceptance);
        assert_eq!(none, Effects::default());
        let queued = b.send(Bytes::from_static(b"early"), false);
        assert!(
            queued.transmit.is_empty(),
            "nothing goes before the call is taken"
        );
        let taken = b.accept();
        assert_eq!(taken.transmit[0].body, PacketBody::CallAccepted);
        assert!(
            matches!(taken.transmit[1].body, PacketBody::Data { ns, .. } if ns.value() == 0),
            "what waited goes with the acceptance"
        );
        assert_eq!(b.state(), State::DataTransfer);

        let (mut c, _) = Call::incoming(lci(3), facilities(), Params::default(), true);
        let refused = c.clear(Cause::AccessBarred, 0);
        assert_eq!(
            refused.transmit[0].body,
            PacketBody::ClearRequest {
                cause: Cause::AccessBarred,
                diagnostic: 0,
                facilities: Bytes::new(),
            }
        );
        // The far end, still awaiting acceptance, is refused.
        let (mut a, _) = Call::request(lci(3), facilities(), Params::default());
        let told = deliver(&refused, &mut a);
        assert_eq!(
            told.indications,
            vec![Indication::Closed(Closed::Refused {
                cause: Cause::AccessBarred,
                diagnostic: 0
            })]
        );
        let _ = deliver(&told, &mut c);
        assert!(c.is_closed());
    }

    #[test]
    fn an_idle_call_is_cleared_when_asked_for() {
        let params = Params {
            idle: Some(Duration::from_secs(60)),
            ..Params::default()
        };
        let (mut b, taken) = Call::incoming(lci(4), facilities(), params, false);
        assert_eq!(
            taken.timers.idle,
            Some(TimerChange::Start(Duration::from_secs(60)))
        );
        let cleared = b.idle_expired();
        assert_eq!(b.state(), State::AwaitingClearConfirmation);
        assert_eq!(cleared.timers.idle, Some(TimerChange::Stop));
    }
}
