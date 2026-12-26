// SPDX-License-Identifier: ISC

//! One ROSE virtual call, from CALL REQUEST to CLEAR CONFIRMATION.
//!
//! The machine is Linux's (`net/rose/rose_in.c`, `rose_out.c`,
//! `rose_timer.c`), which is the ARRL SDL of X.25 PLP adapted to
//! amateur radio: six states, numbered as there.  Ready (0) is not
//! a call.  A call we place waits in Awaiting Call Accepted (1) on
//! T1; one placed to us is answered at once with CALL ACCEPTED into
//! Data Transfer (3), or held in Deferred Call Acceptance (5) until
//! the session decides.  Data Transfer is modulo 8 with a window,
//! no resequencing: a frame out of turn is not taken, and it, or an
//! N(R) that acknowledges nothing we sent, is answered with a reset,
//! Awaiting Reset Confirmation (4) on T2.  A clear, ours for any
//! reason or the far end's, ends in Awaiting Clear Confirmation (2)
//! on T3 or at once.  One timer runs at a time, the state's own (T1,
//! T2, T3, or the acknowledgment hold-back in Data Transfer), an
//! idle timer clears a silent call when the operator asks for one, and
//! the goodbye's timer clears a call whose goodbye still waits.
//!
//! Sans-IO: every input returns `Effects`, the packets to send on
//! the neighbor's link, the timers to set, and what to tell the
//! session.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroUsize;
use std::time::Duration;

use crate::timers::TimerChange;

use bytes::Bytes;

use crate::seq::{Unacknowledgeable, Unacknowledged};
use urf::rose::codec::facility::{Facilities, Failed};
use urf::rose::codec::packet::{Cause, InterruptData, Lci, Packet, PacketBody, ResetCause};
use urf_protocol::seq::{Mod8, Seq, SequenceNumbers};

/// Modulo-8 sequence numbers.
const MODULUS: u8 = 8;

const TAKEN_WHILE_BUSY: u8 = 127;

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
    pub paclen: NonZeroUsize,
    pub workarounds: Workarounds,
}

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Workarounds: u8 {
        const LONG_DATA_PACKETS = 1;
        const MESSAGE_PER_PACKET = 1 << 1;
        const NO_INTERRUPTS = 1 << 2;
        const RESEND_AFTER_RESET = 1 << 3;
    }
}

const GOODBYE_WAIT: Duration = Duration::from_secs(180);

const PACLEN: NonZeroUsize = NonZeroUsize::new(253).unwrap();

pub const PACKET_TOO_LONG: u8 = 39;

const UNAUTHORIZED_INTERRUPT_CONFIRMATION: u8 = 43;

pub const INVALID_PS: u8 = 1;

pub const INVALID_PR: u8 = 2;

const UNIDENTIFIABLE: u8 = 33;

const PACKET_TOO_SHORT: u8 = 38;

const INVALID_GENERAL_FORMAT_IDENTIFIER: u8 = 40;

/// How many frames a call may have unacknowledged at once: one to
/// seven, the modulus leaving no room for an eighth.
pub type Window = crate::seq::Window<{ MODULUS - 1 }>;

impl Default for Params {
    fn default() -> Self {
        Self {
            t1: Duration::from_secs(200),
            t2: Duration::from_secs(180),
            t3: Duration::from_secs(180),
            hold_back: Duration::from_secs(5),
            idle: None,
            window: Window::MAX,
            paclen: PACLEN,
            workarounds: Workarounds::empty(),
        }
    }
}

#[derive(Clone, Copy)]
struct DataPacket<'a> {
    ns: Seq<Mod8>,
    nr: Seq<Mod8>,
    q: bool,
    more: bool,
    data: &'a Bytes,
}

fn refuses_the_packet(diagnostic: u8) -> bool {
    matches!(diagnostic, PACKET_TOO_LONG | PACKET_TOO_SHORT | UNIDENTIFIABLE)
}

impl Params {
    pub fn has(&self, workaround: Workarounds) -> bool {
        self.workarounds.contains(workaround)
    }

    fn longest_piece(&self, message: usize) -> NonZeroUsize {
        match NonZeroUsize::new(message) {
            Some(whole) if self.has(Workarounds::MESSAGE_PER_PACKET) => whole.max(self.paclen),
            _ => self.paclen,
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

/// At most one change per timer: the state's own timer, the idle
/// timer, and the goodbye's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Timers {
    /// T1, T2, T3 or the hold-back, whichever the state uses.
    pub timer: Option<TimerChange>,
    /// The idle timer.
    pub idle: Option<TimerChange>,
    pub goodbye: Option<TimerChange>,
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
        failed: Option<Failed>,
    },
    /// The far end cleared the call.
    Peer {
        /// Why.
        cause: Cause,
        /// The diagnostic code.
        diagnostic: u8,
        failed: Option<Failed>,
    },
    /// We cleared it, and the far end confirmed.
    Local {
        cause: Cause,
        diagnostic: u8,
    },
    /// T1, T2 or `GOODBYE_WAIT` ran out on what came before our clear.
    Timeout,
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Piece {
    data: Bytes,
    qualified: bool,
    more: bool,
}

fn pieces(mut data: Bytes, qualified: bool, paclen: NonZeroUsize) -> impl Iterator<Item = Piece> {
    let mut last = false;
    std::iter::from_fn(move || {
        if last {
            return None;
        }
        last = data.len() <= paclen.get();
        let data = data.split_to(data.len().min(paclen.get()));
        Some(Piece { data, qualified, more: !last })
    })
}

#[derive(Debug, Clone, Copy)]
struct Goodbye {
    cause: Cause,
    diagnostic: u8,
    expires_as: Closed,
}

fn failed_at(facilities: &[u8]) -> Option<Failed> {
    Failed::parse(facilities).ok().flatten()
}

impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { cause, diagnostic, .. } => {
                write!(f, "refused ({cause:?}, diagnostic {diagnostic})")
            }
            Self::Peer { cause, diagnostic, .. } => {
                write!(f, "cleared by the far end ({cause:?}, diagnostic {diagnostic})")
            }
            Self::Local { cause, diagnostic } => {
                write!(f, "cleared ({cause:?}, diagnostic {diagnostic})")
            }
            Self::Timeout => f.write_str("timed out"),
            Self::Idle => f.write_str("idle"),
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
    Reset {
        cause: ResetCause,
        diagnostic: u8,
    },
    Interrupt(InterruptData),
    /// The call is gone.
    Closed(Closed),
}

#[derive(Debug)]
enum Interrupts {
    NoneOut,
    Out { waiting: VecDeque<InterruptData> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    Unidentifiable,
    NoType,
    DeliveryConfirmation,
}

impl Unreadable {
    pub fn diagnostic(self) -> u8 {
        match self {
            Self::Unidentifiable => UNIDENTIFIABLE,
            Self::NoType => PACKET_TOO_SHORT,
            Self::DeliveryConfirmation => INVALID_GENERAL_FORMAT_IDENTIFIER,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptRefused {
    NoInterrupts,
    NotReady,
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
pub struct Call {
    lci: Lci,
    state: State,
    params: Params,
    longest_taken: NonZeroUsize,
    facilities: Facilities,
    user_data: Bytes,
    /// What is out: V(A) to V(S) and the pieces between them.
    window: Unacknowledged<Mod8, Piece>,
    /// V(R), and V(L): the last N(R) we sent.
    vr: Seq<Mod8>,
    vl: Seq<Mod8>,
    ack_pending: bool,
    peer_busy: bool,
    own_busy: bool,
    taken_while_busy: u8,
    /// REJ-driven resends in a row with nothing acknowledged since.
    rejects: u8,
    /// Data the window has not yet taken.
    outbox: VecDeque<Piece>,
    interrupts: Interrupts,
    again: usize,
    sent_again: u64,
    /// The session has said goodbye and the CLEAR REQUEST is waiting
    /// on what it wrote; see `goodbye`.
    goodbye: Option<Goodbye>,
    /// How the call ends once the far end answers our CLEAR REQUEST:
    /// `Local`, `Timeout` when T1, T2 or `GOODBYE_WAIT` running out
    /// sent it, or `Idle` when the idle timer did.
    clearing: Closed,
}

impl Call {
    /// Place a call on `lci`: CALL REQUEST goes, T1 runs.
    pub fn request(
        lci: Lci,
        facilities: Facilities,
        user_data: Bytes,
        params: Params,
    ) -> (Self, Effects) {
        let mut call = Self::new(lci, facilities, params, State::AwaitingCallAccepted);
        call.user_data = user_data;
        let mut out = Effects::default();
        call.ask(&mut out);
        (call, out)
    }

    /// Ask again on `lci`, a channel to the next alternative route,
    /// the last having refused the call, or lost its link, before
    /// accepting it: CALL REQUEST goes there, T1 runs afresh, and what
    /// the session wrote still waits for CALL ACCEPTED.  A call past
    /// Awaiting Call Accepted stays where it is.
    pub fn redirect(&mut self, lci: Lci) -> Effects {
        let mut out = Effects::default();
        if self.state == State::AwaitingCallAccepted {
            self.lci = lci;
            self.ask(&mut out);
        }
        out
    }

    /// CALL REQUEST, and T1.
    fn ask(&self, out: &mut Effects) {
        out.transmit.push(self.packet(PacketBody::CallRequest {
            dest: self.facilities.called.address,
            src: self.facilities.calling.address,
            facilities: Bytes::from([self.facilities.encode(), self.user_data.to_vec()].concat()),
        }));
        out.timers.timer = Some(TimerChange::Start(self.params.t1));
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
            longest_taken: params.paclen,
            facilities,
            user_data: Bytes::new(),
            window,
            vr: Seq::zero(Mod8),
            vl: Seq::zero(Mod8),
            ack_pending: false,
            rejects: 0,
            peer_busy: false,
            own_busy: false,
            taken_while_busy: 0,
            outbox: VecDeque::new(),
            interrupts: Interrupts::NoneOut,
            again: 0,
            sent_again: 0,
            goodbye: None,
            clearing: Closed::Local { cause: Cause::DteOriginated, diagnostic: 0 },
        }
    }

    pub fn params(&self) -> Params {
        self.params
    }

    pub fn retune(&mut self, params: Params) -> Effects {
        let mut out = Effects::default();
        let changed = self.params.idle != params.idle;
        self.params = params;
        self.longest_taken = self.longest_taken.max(params.paclen);
        if changed && matches!(self.state, State::DataTransfer | State::AwaitingResetConfirmation) {
            out.timers.idle = Some(params.idle.map_or(TimerChange::Stop, TimerChange::Start));
        }
        out
    }

    pub fn run_as(&mut self, params: Params) {
        self.params = params;
        self.longest_taken = params.paclen;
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

    pub fn unsent(&self) -> usize {
        self.outbox.iter().skip(self.again).filter(|piece| !piece.more).count()
    }

    pub fn outstanding(&self) -> usize {
        self.again + usize::from(self.window.outstanding())
    }

    pub fn sequence(&self) -> SequenceNumbers {
        SequenceNumbers::new(self.window.vs(), self.vr, self.window.va())
    }

    pub fn sent_again(&self) -> u64 {
        self.sent_again
    }

    /// Take a deferred call: CALL ACCEPTED, into Data Transfer.
    pub fn accept(&mut self) -> Effects {
        let mut out = Effects::default();
        if self.state != State::DeferredCallAcceptance {
            return out;
        }
        self.state = State::DataTransfer;
        out.transmit.push(self.packet(PacketBody::CallAccepted));
        out.timers.idle = self.idle_start();
        self.kick(&mut out);
        out
    }

    /// The session has said goodbye: the CLEAR REQUEST waits on what
    /// the session wrote, and goes when the far end has acknowledged
    /// it all, across a reset that is not yet confirmed as in Data
    /// Transfer, and before the call is accepted as after.
    ///
    /// X.25 clears an SVC abruptly and says undelivered data may go
    /// with it, which is why the D bit exists; the session interface
    /// promises instead that a goodbye follows what was written, as it
    /// does on an AX.25 link and a NET/ROM circuit, and a client
    /// cannot see which of the three it is on.  What bounds the wait
    /// is what bounds the rest of the call, PLP not retransmitting
    /// data itself: T1 until the call is accepted, then the idle timer
    /// where the operator set one, and the restart when the link comes
    /// back, and at the latest `GOODBYE_WAIT` with nothing acknowledged.
    /// A call refused while the goodbye waits tells the session so, and
    /// nothing it wrote was delivered.
    pub fn goodbye(&mut self, cause: Cause, diagnostic: u8) -> Effects {
        self.say(Goodbye { cause, diagnostic, expires_as: Closed::Timeout })
    }

    pub fn stop(&mut self) -> Effects {
        let cause = Cause::DteOriginated;
        let diagnostic = 0;
        self.say(Goodbye { cause, diagnostic, expires_as: Closed::Local { cause, diagnostic } })
    }

    fn say(&mut self, goodbye: Goodbye) -> Effects {
        if !matches!(
            self.state,
            State::AwaitingCallAccepted | State::DataTransfer | State::AwaitingResetConfirmation
        ) || self.owed() == 0
        {
            return self.clear(goodbye.cause, goodbye.diagnostic);
        }
        let mut out = Effects::default();
        if self.goodbye.is_none() {
            self.goodbye = Some(goodbye);
            out.timers.goodbye = self.goodbye_start();
        }
        out
    }

    fn goodbye_start(&self) -> Option<TimerChange> {
        self.goodbye.map(|_| TimerChange::Start(GOODBYE_WAIT))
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
        self.clear_queues(out);
        self.state = State::AwaitingClearConfirmation;
        self.clearing = Closed::Local { cause, diagnostic };
        out.transmit.push(self.packet(PacketBody::ClearRequest {
            cause,
            diagnostic,
            facilities: Bytes::new(),
        }));
        out.timers.timer = Some(TimerChange::Start(self.params.t3));
        out.timers.idle = Some(TimerChange::Stop);
    }

    /// Data to send, in one packet when it fits or the call has
    /// `MESSAGE_PER_PACKET`, and otherwise in several, all but the
    /// last marked M: queued, and sent while the window has room and
    /// the far end is not busy.
    pub fn send(&mut self, data: Bytes, qualified: bool) -> Effects {
        let mut out = Effects::default();
        if self.goodbye.is_some()
            || self.state == State::Ready
            || self.state == State::AwaitingClearConfirmation
        {
            return out;
        }
        let longest = self.params.longest_piece(data.len());
        self.outbox.extend(pieces(data, qualified, longest));
        self.kick(&mut out);
        out
    }

    pub fn interrupt(&mut self, data: InterruptData) -> Result<Effects, InterruptRefused> {
        if self.params.has(Workarounds::NO_INTERRUPTS) {
            return Err(InterruptRefused::NoInterrupts);
        }
        if self.state != State::DataTransfer {
            return Err(InterruptRefused::NotReady);
        }
        let mut out = Effects::default();
        match &mut self.interrupts {
            Interrupts::NoneOut => self.send_interrupt(data, VecDeque::new(), &mut out),
            Interrupts::Out { waiting } => waiting.push_back(data),
        }
        Ok(out)
    }

    fn send_interrupt(
        &mut self,
        data: InterruptData,
        waiting: VecDeque<InterruptData>,
        out: &mut Effects,
    ) {
        self.interrupts = Interrupts::Out { waiting };
        out.transmit.push(self.packet(PacketBody::Interrupt { data }));
    }

    pub fn on_unreadable(&mut self, unreadable: Unreadable) -> Effects {
        let mut out = Effects::default();
        if self.state != State::DataTransfer {
            return out;
        }
        let diagnostic = unreadable.diagnostic();
        if unreadable == Unreadable::DeliveryConfirmation {
            let cause = ResetCause::IncompatibleDestination;
            out.tell(Indication::Reset { cause, diagnostic });
            self.reset(cause, diagnostic, &mut out);
        } else {
            self.reset_for_error(diagnostic, &mut out);
        }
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
        if has_room {
            self.taken_while_busy = 0;
        }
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
                    out.timers.timer = Some(TimerChange::Stop);
                    out.timers.idle = self.idle_start();
                    out.timers.goodbye = self.goodbye_start();
                    out.tell(Indication::Connected);
                }
                PacketBody::ClearRequest { cause, diagnostic, facilities } => {
                    self.confirm_clear(&mut out);
                    self.end(
                        &mut out,
                        Closed::Refused {
                            cause: *cause,
                            diagnostic: *diagnostic,
                            failed: failed_at(facilities),
                        },
                    );
                }
                _ => {}
            },
            State::AwaitingClearConfirmation => match &packet.body {
                PacketBody::ClearRequest { .. } => {
                    self.confirm_clear(&mut out);
                    self.end(&mut out, self.clearing);
                }
                PacketBody::ClearConfirmation => self.end(&mut out, self.clearing),
                _ => {}
            },
            State::DataTransfer => self.on_data_transfer(packet, &mut out),
            State::AwaitingResetConfirmation => match &packet.body {
                PacketBody::ResetRequest { .. } => {
                    out.transmit.push(self.packet(PacketBody::ResetConfirmation));
                    self.reset_done(&mut out);
                }
                PacketBody::ResetConfirmation => self.reset_done(&mut out),
                PacketBody::ClearRequest { cause, diagnostic, facilities } => {
                    self.confirm_clear(&mut out);
                    self.end(
                        &mut out,
                        Closed::Peer {
                            cause: *cause,
                            diagnostic: *diagnostic,
                            failed: failed_at(facilities),
                        },
                    );
                }
                _ => {}
            },
            State::DeferredCallAcceptance => {
                if let PacketBody::ClearRequest { cause, diagnostic, facilities } = &packet.body {
                    self.confirm_clear(&mut out);
                    self.end(
                        &mut out,
                        Closed::Peer {
                            cause: *cause,
                            diagnostic: *diagnostic,
                            failed: failed_at(facilities),
                        },
                    );
                }
            }
        }
        self.kick(&mut out);
        if let Some(Goodbye { cause, diagnostic, .. }) = self.goodbye
            && self.owed() == 0
        {
            self.clear_now(cause, diagnostic, &mut out);
        }
        out
    }

    fn on_data_transfer(&mut self, packet: &Packet, out: &mut Effects) {
        match &packet.body {
            PacketBody::ResetRequest { cause, diagnostic } => {
                out.tell(Indication::Reset { cause: *cause, diagnostic: *diagnostic });
                out.transmit.push(self.packet(PacketBody::ResetConfirmation));
                self.after_reset(refuses_the_packet(*diagnostic));
                self.zero();
                out.timers.timer = Some(TimerChange::Stop);
                out.timers.idle = self.idle_start();
            }
            PacketBody::ClearRequest { cause, diagnostic, facilities } => {
                self.confirm_clear(out);
                self.end(
                    out,
                    Closed::Peer {
                        cause: *cause,
                        diagnostic: *diagnostic,
                        failed: failed_at(facilities),
                    },
                );
            }
            PacketBody::Rr { nr } | PacketBody::Rnr { nr } | PacketBody::Rej { nr } => {
                self.on_flow_control(&packet.body, *nr, out);
            }
            PacketBody::Data { ns, nr, q, more, data } => {
                self.on_data(DataPacket { ns: *ns, nr: *nr, q: *q, more: *more, data }, out);
            }
            PacketBody::Interrupt { data } => {
                out.transmit.push(self.packet(PacketBody::InterruptConfirmation));
                out.timers.idle = self.idle_start();
                out.tell(Indication::Interrupt(data.clone()));
            }
            PacketBody::InterruptConfirmation => self.on_interrupt_confirmation(out),
            _ => {}
        }
    }

    fn on_interrupt_confirmation(&mut self, out: &mut Effects) {
        match std::mem::replace(&mut self.interrupts, Interrupts::NoneOut) {
            Interrupts::NoneOut => {
                self.reset_for_error(UNAUTHORIZED_INTERRUPT_CONFIRMATION, out);
            }
            Interrupts::Out { mut waiting } => {
                if let Some(next) = waiting.pop_front() {
                    self.send_interrupt(next, waiting, out);
                }
            }
        }
    }

    fn on_data(&mut self, packet: DataPacket<'_>, out: &mut Effects) {
        let DataPacket { ns, nr, q, more, data } = packet;
        self.peer_busy = false;
        if data.len() > self.longest_taken.get() && !self.params.has(Workarounds::LONG_DATA_PACKETS)
        {
            self.reset_for_error(PACKET_TOO_LONG, out);
        } else if self.acknowledge(nr, out).is_err() {
            self.reset_for_error(INVALID_PR, out);
        } else if !self.takes(ns) {
            self.enquiry_response(out);
            self.reset_for_error(INVALID_PS, out);
        } else {
            let data = Indication::Data { data: data.clone(), qualified: q, more };
            self.on_next_data(data, out);
        }
    }

    fn acknowledge(&mut self, nr: Seq<Mod8>, out: &mut Effects) -> Result<u8, Unacknowledgeable> {
        let acknowledged = self.window.acknowledge(nr)?;
        if acknowledged > 0 {
            out.timers.goodbye = self.goodbye_start();
        }
        Ok(acknowledged)
    }

    fn takes(&self, ns: Seq<Mod8>) -> bool {
        ns == self.vr && ns.distance_from(self.vl) < self.params.window.get()
    }

    fn on_flow_control(&mut self, body: &PacketBody, nr: Seq<Mod8>, out: &mut Effects) {
        match self.acknowledge(nr, out) {
            Err(_) => return self.reset_for_error(INVALID_PR, out),
            Ok(0) => {}
            Ok(_) => self.rejects = 0,
        }
        self.peer_busy = matches!(body, PacketBody::Rnr { .. });
        if !matches!(body, PacketBody::Rej { .. }) {
            return;
        }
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
            out.tell(Indication::Reset { cause: ResetCause::DteOriginated, diagnostic: 0 });
            self.reset(ResetCause::DteOriginated, 0, out);
            return;
        }
        self.rejects += 1;
        self.requeue();
    }

    fn on_next_data(&mut self, data: Indication, out: &mut Effects) {
        if self.own_busy {
            if self.taken_while_busy == TAKEN_WHILE_BUSY {
                self.clear_now(Cause::NetworkCongestion, 0, out);
                return;
            }
            self.taken_while_busy += 1;
        }
        out.timers.idle = self.idle_start();
        self.vr = self.vr.next();
        out.tell(data);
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

    /// The state's timer ran out: T1 or T2, and the call is cleared,
    /// to end as timed out; T3, and it is gone, as what it was cleared
    /// for; the hold-back, and the acknowledgment goes.
    pub fn timer_expired(&mut self) -> Effects {
        let mut out = Effects::default();
        match self.state {
            State::AwaitingCallAccepted | State::AwaitingResetConfirmation => {
                self.clear_queues(&mut out);
                self.state = State::AwaitingClearConfirmation;
                // The far end answering this clear does not make it
                // ours: the call timed out, and the session is told so.
                self.clearing = Closed::Timeout;
                out.transmit.push(self.packet(PacketBody::ClearRequest {
                    cause: Cause::DteOriginated,
                    diagnostic: 0,
                    facilities: Bytes::new(),
                }));
                out.timers.timer = Some(TimerChange::Start(self.params.t3));
            }
            State::AwaitingClearConfirmation => self.end(&mut out, self.clearing),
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
        let out = self.clear(Cause::DteOriginated, 0);
        if !out.transmit.is_empty() {
            self.clearing = Closed::Idle;
        }
        out
    }

    pub fn goodbye_expired(&mut self) -> Effects {
        let mut out = Effects::default();
        if let Some(Goodbye { cause, diagnostic, expires_as }) = self.goodbye {
            self.clear_now(cause, diagnostic, &mut out);
            self.clearing = expires_as;
        }
        out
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
        while let Some(piece) = self.outbox.pop_front() {
            let ns = match self.window.send(piece.clone()) {
                Ok(ns) => ns,
                Err(piece) => {
                    self.outbox.push_front(piece);
                    break;
                }
            };
            if self.again > 0 {
                self.again -= 1;
                self.sent_again += 1;
            }
            out.transmit.push(self.packet(PacketBody::Data {
                ns,
                nr: self.vr,
                q: piece.qualified,
                more: piece.more,
                data: piece.data,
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

    fn after_reset(&mut self, refused: bool) {
        if self.params.has(Workarounds::RESEND_AFTER_RESET) && !refused {
            self.requeue();
        } else {
            self.discard();
        }
    }

    fn discard(&mut self) {
        let mut discarded = self.window.withdraw();
        discarded.extend(self.outbox.drain(..self.again));
        self.again = 0;
        if discarded.back().is_some_and(|piece| piece.more) {
            while let Some(piece) = self.outbox.pop_front() {
                if !piece.more {
                    break;
                }
            }
        }
    }

    /// What was sent and not acknowledged goes again from V(A)
    /// (rose_requeue_frames).
    fn requeue(&mut self) {
        let mut again = self.window.withdraw();
        self.again += again.len();
        again.append(&mut self.outbox);
        self.outbox = again;
    }

    /// An N(R) that acknowledges nothing, or an N(S) out of sequence:
    /// RESET REQUEST, T2.
    fn reset_for_error(&mut self, diagnostic: u8, out: &mut Effects) {
        out.tell(Indication::Reset { cause: ResetCause::RemoteProcedure, diagnostic });
        self.reset(ResetCause::LocalProcedure, diagnostic, out);
    }

    fn reset(&mut self, cause: ResetCause, diagnostic: u8, out: &mut Effects) {
        out.transmit.push(self.packet(PacketBody::ResetRequest { cause, diagnostic }));
        self.after_reset(false);
        self.zero();
        self.state = State::AwaitingResetConfirmation;
        out.timers.timer = Some(TimerChange::Start(self.params.t2));
        out.timers.idle = Some(TimerChange::Stop);
    }

    /// The reset is confirmed either way: back to Data Transfer.
    fn reset_done(&mut self, out: &mut Effects) {
        self.zero();
        self.state = State::DataTransfer;
        out.timers.timer = Some(TimerChange::Stop);
        out.timers.idle = self.idle_start();
    }

    fn confirm_clear(&mut self, out: &mut Effects) {
        out.transmit.push(self.packet(PacketBody::ClearConfirmation));
    }

    /// The call is over: no timers, nothing queued, the session told.
    fn end(&mut self, out: &mut Effects, why: Closed) {
        self.state = State::Ready;
        self.clear_queues(out);
        out.timers.timer = Some(TimerChange::Stop);
        out.timers.idle = Some(TimerChange::Stop);
        out.tell(Indication::Closed(why));
    }

    /// Nothing waiting, nothing out, and so no goodbye waiting on
    /// either (rose_clear_queues).
    fn clear_queues(&mut self, out: &mut Effects) {
        self.outbox.clear();
        self.again = 0;
        self.window.restart();
        if self.goodbye.take().is_some() {
            out.timers.goodbye = Some(TimerChange::Stop);
        }
    }

    fn zero(&mut self) {
        self.interrupts = Interrupts::NoneOut;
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
        Packet { lci: self.lci, body }
    }
}

#[cfg(test)]
mod tests;
