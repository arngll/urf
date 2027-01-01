// SPDX-License-Identifier: ISC

//! One ROSE virtual call, from CALL REQUEST to CLEAR CONFIRMATION.
//!
//! The machine is Linux's (`net/rose/rose_in.c`, `rose_out.c`,
//! `rose_timer.c`), which is the ARRL SDL of X.25 PLP adapted to
//! amateur radio: six states, numbered as there.  Ready (0) is not
//! a call.  A call we place waits in Awaiting Call Accepted (1) on
//! T1; one placed to us is held in Deferred Call Acceptance (5) until
//! the session decides.  Data Transfer (3) is modulo 8 with a window,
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
use std::num::{NonZeroU8, NonZeroUsize};
use std::time::{Duration, Instant};

use crate::stream::{self, Stream};
use crate::timers::TimerChange;
use crate::waiting::Waiting;

use bytes::Bytes;

use super::annex_c::{
    self, Action, INVALID_GENERAL_FORMAT_IDENTIFIER, PACKET_TOO_SHORT, Received, UNIDENTIFIABLE,
};
use crate::seq::{Unacknowledgeable, Unacknowledged};
use urf::rose::Address;
use urf::rose::codec::facility::{Facilities, Failed};
use urf::rose::codec::packet::{Cause, InterruptData, Lci, Packet, PacketBody, ResetCause};
use urf_protocol::seq::{Mod8, Seq, SequenceNumbers};

/// Modulo-8 sequence numbers.
const MODULUS: u8 = 8;

const KEPT_WITHOUT_ROOM: u8 = 127;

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
    pub client_paclen: Option<NonZeroUsize>,
    pub link_carries: NonZeroUsize,
    pub workarounds: Workarounds,
    pub cleared_at: Option<Failed>,
    pub reset_limit: Option<NonZeroU8>,
}

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Workarounds: u8 {
        const LONG_DATA_PACKETS = 1;
        const MESSAGE_PER_PACKET = 1 << 1;
        const NO_INTERRUPTS = 1 << 2;
        const RESEND_AFTER_RESET = 1 << 3;
        const CONFIRMS_COLLISIONS = 1 << 4;
    }
}

const HANGING_UP: ClearRequest =
    ClearRequest { cause: Cause::DteOriginated, diagnostic: 0, failed: None };

const GOODBYE_WAIT: Duration = Duration::from_secs(180);

const PACLEN: NonZeroUsize = NonZeroUsize::new(253).unwrap();

pub const PACKET_TOO_LONG: u8 = 39;

const UNAUTHORIZED_INTERRUPT_CONFIRMATION: u8 = 43;

const UNAUTHORIZED_INTERRUPT: u8 = 44;

pub const INVALID_PS: u8 = 1;

pub const INVALID_PR: u8 = 2;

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
            client_paclen: None,
            link_carries: NonZeroUsize::MAX,
            workarounds: Workarounds::empty(),
            cleared_at: None,
            reset_limit: None,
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

#[derive(Clone, Copy)]
struct ResetCauses {
    far_end: ResetCause,
    session: ResetCause,
}

fn refuses_the_packet(diagnostic: u8) -> bool {
    matches!(diagnostic, PACKET_TOO_LONG | PACKET_TOO_SHORT | UNIDENTIFIABLE)
}

impl Params {
    pub fn has(&self, workaround: Workarounds) -> bool {
        self.workarounds.contains(workaround)
    }

    pub fn cut_at(&self) -> NonZeroUsize {
        self.client_paclen.unwrap_or(self.paclen)
    }

    pub fn paclen_in_force(&self) -> NonZeroUsize {
        self.cut_at().min(self.link_carries)
    }

    fn longest_piece(&self, waiting: &Waiting) -> NonZeroUsize {
        if self.has(Workarounds::MESSAGE_PER_PACKET) {
            self.link_carries
        } else {
            waiting.longest_piece(self.link_carries)
        }
    }

    fn packets_for(&self, message: &Message) -> usize {
        message.waiting.pieces(self.longest_piece(&message.waiting))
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
    Fault {
        diagnostic: u8,
    },
    /// T1, T2 or `GOODBYE_WAIT` ran out on what came before our clear.
    Timeout,
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub data: Bytes,
    pub qualified: bool,
    pub more: bool,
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
            Self::Fault { diagnostic } => {
                write!(
                    f,
                    "cleared for a procedure error of the far end's (diagnostic {diagnostic})"
                )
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
    InterruptConfirmed,
    /// The call is gone.
    Closed(Closed),
}

#[derive(Debug, Default)]
struct Interrupts {
    out: bool,
    waiting: VecDeque<InterruptData>,
}

impl Interrupts {
    fn unconfirmed(&self) -> usize {
        usize::from(self.out) + self.waiting.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterruptIn {
    NoneIn,
    Unconfirmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Crossed {
    Clears,
    Resets,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unreadable {
    Unidentifiable,
    NoType,
    DeliveryConfirmation,
    InterruptTooShort,
    InterruptTooLong,
    CallRequest { diagnostic: u8 },
}

impl Unreadable {
    pub fn received(self) -> Received {
        match self {
            Self::Unidentifiable => Received::UnknownType,
            Self::NoType => Received::NoType,
            Self::CallRequest { .. } => Received::CallRequest,
            Self::DeliveryConfirmation | Self::InterruptTooShort | Self::InterruptTooLong => {
                Received::DataInterruptOrFlowControl
            }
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallRequest {
    called: Address,
    calling: Address,
    facilities_and_user_data: Bytes,
}

impl CallRequest {
    pub fn new(facilities: &Facilities, user_data: &[u8]) -> Self {
        Self {
            called: facilities.called.address,
            calling: facilities.calling.address,
            facilities_and_user_data: [&facilities.encode()[..], user_data].concat().into(),
        }
    }

    pub fn passed_on(called: Address, calling: Address, facilities_and_user_data: Bytes) -> Self {
        Self { called, calling, facilities_and_user_data }
    }

    pub fn called(&self) -> Address {
        self.called
    }

    pub fn calling(&self) -> Address {
        self.calling
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClearRequest {
    pub cause: Cause,
    pub diagnostic: u8,
    pub failed: Option<Failed>,
}

impl ClearRequest {
    fn facilities(&self) -> Bytes {
        self.failed.map(|at| at.encode().into()).unwrap_or_default()
    }
}

impl From<CallRequest> for PacketBody {
    fn from(request: CallRequest) -> Self {
        Self::CallRequest {
            dest: request.called,
            src: request.calling,
            facilities: request.facilities_and_user_data,
        }
    }
}

#[derive(Debug)]
struct Message {
    waiting: Waiting,
    qualified: bool,
    more: bool,
    behind: usize,
}

#[derive(Debug, Default)]
struct Outbox {
    messages: VecDeque<Message>,
    mid_message: bool,
    stream: Option<Stream>,
}

impl Outbox {
    fn push(&mut self, Piece { data, qualified, more }: Piece, paclen: NonZeroUsize) {
        let held = self.stream.as_ref().map_or(0, Stream::held);
        let ahead: usize = self.messages.iter().map(|message| message.behind).sum();
        let (waiting, behind) = (Waiting::new(paclen, data), held - ahead);
        self.messages.push_back(Message { waiting, qualified, more, behind });
    }

    fn unsent(&self) -> usize {
        self.messages.len() + self.stream.as_ref().map_or(0, Stream::unsent)
    }

    fn clear(&mut self) {
        self.messages.clear();
        self.mid_message = false;
        if let Some(stream) = &mut self.stream {
            stream.clear();
        }
    }

    fn cut_size(&self, paclen: NonZeroUsize) -> Option<NonZeroUsize> {
        match self.messages.front() {
            Some(message) => NonZeroUsize::new(message.behind).map(|behind| behind.min(paclen)),
            None => Some(paclen),
        }
    }

    fn next_cut(&self, paclen: NonZeroUsize, link: stream::Link) -> Option<Instant> {
        self.stream.as_ref()?.due_at(self.cut_size(paclen)?, link)
    }

    fn next_frame(
        &mut self,
        now: Instant,
        paclen: NonZeroUsize,
        link: stream::Link,
    ) -> Option<Piece> {
        let size = self.cut_size(paclen)?;
        let stream::Frame { data, .. } = self.stream.as_mut()?.cut(now, size, link)?;
        if let Some(message) = self.messages.front_mut() {
            message.behind -= data.len();
        }
        Some(Piece { data, qualified: false, more: false })
    }

    fn next_piece(&mut self, params: &Params) -> Option<Piece> {
        let message = self.messages.front_mut().filter(|message| message.behind == 0)?;
        let data = message.waiting.next_piece(params.longest_piece(&message.waiting));
        let cut = !message.waiting.is_empty();
        let piece = Piece { data, qualified: message.qualified, more: cut || message.more };
        if !cut {
            self.messages.pop_front();
        }
        self.mid_message = piece.more;
        Some(piece)
    }

    fn drop_rest_of_message(&mut self) {
        while std::mem::take(&mut self.mid_message)
            && let Some(rest) = self.messages.pop_front()
        {
            self.mid_message = rest.more;
        }
    }
}

/// A virtual call.
///
/// The three booleans are independent flags, each set and cleared by
/// its own event (an acknowledgment owed, the peer busy, this end
/// busy); none is a state of another,
/// so they are not an enum.
#[derive(Debug)]
pub struct Call {
    lci: Lci,
    state: State,
    params: Params,
    stream_carried: NonZeroUsize,
    /// What is out: V(A) to V(S) and the pieces between them.
    window: Unacknowledged<Mod8, Piece>,
    /// V(R), and V(L): the last N(R) we sent.
    vr: Seq<Mod8>,
    vl: Seq<Mod8>,
    ack_pending: bool,
    peer_busy: bool,
    own_busy: bool,
    kept_without_room: Option<u8>,
    /// REJ-driven resends in a row with nothing acknowledged since.
    rejects: u8,
    resets_since_data: u8,
    /// Data the window has not yet taken.
    outbox: Outbox,
    interrupts: Interrupts,
    interrupt_in: InterruptIn,
    again: VecDeque<Piece>,
    sent_again: u64,
    /// The session has said goodbye and the CLEAR REQUEST is waiting
    /// on what it wrote; see `goodbye`.
    goodbye: Option<ClearRequest>,
    /// How the call ends once the far end answers our CLEAR REQUEST:
    /// `Local`, `Timeout` when T1, T2 or `GOODBYE_WAIT` running out
    /// sent it, or `Idle` when the idle timer did.
    clearing: Option<Closed>,
    crossed: Option<Crossed>,
}

impl Call {
    /// Place a call on `lci`: CALL REQUEST goes, T1 runs.
    pub fn request(lci: Lci, request: CallRequest, params: Params) -> (Self, Effects) {
        let call = Self::new(lci, params, State::AwaitingCallAccepted);
        let mut out = Effects::default();
        call.ask(request, &mut out);
        (call, out)
    }

    /// Ask again on `lci`, a channel to the next alternative route,
    /// the last having refused the call, or lost its link, before
    /// accepting it: CALL REQUEST goes there, T1 runs afresh, and what
    /// the session wrote still waits for CALL ACCEPTED.  A call past
    /// Awaiting Call Accepted stays where it is.
    pub fn redirect(&mut self, lci: Lci, request: CallRequest) -> Effects {
        let mut out = Effects::default();
        if self.state == State::AwaitingCallAccepted {
            self.lci = lci;
            self.ask(request, &mut out);
        }
        out
    }

    /// CALL REQUEST, and T1.
    fn ask(&self, request: CallRequest, out: &mut Effects) {
        out.transmit.push(self.packet(request.into()));
        out.timers.timer = Some(TimerChange::Start(self.params.t1));
    }

    /// A call placed to us on `lci`: held for `accept` or `clear`.
    pub fn incoming(lci: Lci, params: Params) -> Self {
        Self::new(lci, params, State::DeferredCallAcceptance)
    }

    pub fn refused(lci: Lci, cause: Cause, diagnostic: u8, params: Params) -> (Self, Effects) {
        let mut call = Self::incoming(lci, params);
        let mut out = Effects::default();
        call.request_clear(call.failed_here(cause, diagnostic), &mut out);
        (call, out)
    }

    pub fn free(lci: Lci, params: Params) -> Self {
        Self::new(lci, params, State::Ready)
    }

    fn new(lci: Lci, params: Params, state: State) -> Self {
        let window =
            Unacknowledged::new(Mod8, params.window.into()).expect("a window is one to seven");
        Self {
            lci,
            state,
            params,
            stream_carried: NonZeroUsize::MAX,
            window,
            vr: Seq::zero(Mod8),
            vl: Seq::zero(Mod8),
            ack_pending: false,
            rejects: 0,
            resets_since_data: 0,
            peer_busy: false,
            own_busy: false,
            kept_without_room: None,
            outbox: Outbox::default(),
            interrupts: Interrupts::default(),
            interrupt_in: InterruptIn::NoneIn,
            again: VecDeque::new(),
            sent_again: 0,
            goodbye: None,
            clearing: None,
            crossed: None,
        }
    }

    pub fn params(&self) -> Params {
        self.params
    }

    pub fn retune(&mut self, params: Params) -> Effects {
        let mut out = Effects::default();
        let changed = self.params.idle != params.idle;
        self.params = params;
        if changed && self.state == State::DataTransfer {
            out.timers.idle = Some(params.idle.map_or(TimerChange::Stop, TimerChange::Start));
        }
        out
    }

    pub fn run_as(&mut self, params: Params) {
        self.params = params;
    }

    /// The channel this call is on.
    pub fn lci(&self) -> Lci {
        self.lci
    }

    /// Where the call is.
    pub fn state(&self) -> State {
        self.state
    }

    /// Whether the call is over.
    pub fn is_closed(&self) -> bool {
        self.state == State::Ready
    }

    pub fn holds_its_channel(&self) -> bool {
        self.state != State::Ready || self.may_be_confirmed_late()
    }

    fn may_be_confirmed_late(&self) -> bool {
        self.crossed == Some(Crossed::Clears)
    }

    /// Pieces waiting for the window.
    pub fn queued(&self) -> usize {
        let unsent = self.outbox.messages.iter().map(|message| self.params.packets_for(message));
        let frames = self
            .outbox
            .stream
            .as_ref()
            .map_or(0, |stream| stream.full_frames(self.stream_paclen()));
        self.again.len() + unsent.sum::<usize>() + frames
    }

    pub fn unsent(&self) -> usize {
        let continued = self.outbox.messages.iter().filter(|message| message.more).count();
        self.outbox.unsent() - continued
    }

    pub fn send_as_stream(&mut self, hold_limit: Duration) {
        self.outbox.stream = Some(Stream::new(hold_limit));
    }

    pub fn set_hold_limit(&mut self, hold_limit: Duration) {
        if let Some(stream) = &mut self.outbox.stream {
            stream.set_hold_limit(hold_limit);
        }
    }

    pub fn fit_stream(&mut self, carried: NonZeroUsize) {
        self.stream_carried = carried;
    }

    pub fn stream_carried(&self) -> NonZeroUsize {
        self.stream_carried
    }

    fn stream_paclen(&self) -> NonZeroUsize {
        self.params.paclen_in_force().min(self.stream_carried)
    }

    pub fn cut_size(&self) -> Option<NonZeroUsize> {
        self.outbox.stream.as_ref().map(|_| self.stream_paclen())
    }

    pub fn next_cut(&self) -> Option<Instant> {
        self.outbox.next_cut(self.stream_paclen(), self.link_for_stream())
    }

    fn link_for_stream(&self) -> stream::Link {
        if self.can_send() { stream::Link::Open } else { stream::Link::Closed }
    }

    pub fn outstanding(&self) -> usize {
        self.again.len() + usize::from(self.window.outstanding())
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
        self.goodbye_with(ClearRequest { cause, diagnostic, failed: None })
    }

    pub fn goodbye_with(&mut self, clear: ClearRequest) -> Effects {
        if !matches!(
            self.state,
            State::AwaitingCallAccepted | State::DataTransfer | State::AwaitingResetConfirmation
        ) || self.owed() == 0
        {
            return self.clear_with(clear);
        }
        let mut out = Effects::default();
        if self.goodbye.is_none() {
            self.goodbye = Some(clear);
            if let Some(stream) = &mut self.outbox.stream {
                stream.end();
            }
            out.timers.goodbye = self.goodbye_start();
        }
        out
    }

    fn goodbye_start(&self) -> Option<TimerChange> {
        self.goodbye.map(|_| TimerChange::Start(GOODBYE_WAIT))
    }

    /// What the far end has yet to acknowledge, queued and sent alike.
    fn owed(&self) -> usize {
        self.outbox.unsent() + self.outstanding() + self.interrupts.unconfirmed()
    }

    /// Refuse a deferred call, or clear one, for `cause`: CLEAR
    /// REQUEST goes, T3 runs, and what is queued is dropped.
    pub fn clear(&mut self, cause: Cause, diagnostic: u8) -> Effects {
        self.clear_with(ClearRequest { cause, diagnostic, failed: None })
    }

    pub fn clear_with(&mut self, clear: ClearRequest) -> Effects {
        let mut out = Effects::default();
        self.clear_as_asked(clear, &mut out);
        out
    }

    fn clear_as_asked(&mut self, clear: ClearRequest, out: &mut Effects) {
        let ClearRequest { cause, diagnostic, .. } = clear;
        self.clear_now(clear, Closed::Local { cause, diagnostic }, out);
    }

    fn clear_now(&mut self, clear: ClearRequest, clearing: Closed, out: &mut Effects) {
        match self.state {
            State::Ready | State::AwaitingClearConfirmation => return,
            _ => {}
        }
        self.clearing = Some(clearing);
        self.request_clear(clear, out);
    }

    fn clear_for_error(&mut self, diagnostic: u8, out: &mut Effects) {
        let mut clear = ClearRequest { cause: Cause::LocalProcedure, diagnostic, failed: None };
        if self.state != State::Ready {
            out.tell(Indication::Closed(Closed::Fault { diagnostic }));
            clear = self.failed_here(clear.cause, diagnostic);
        }
        self.clearing = None;
        self.request_clear(clear, out);
    }

    fn failed_here(&self, cause: Cause, diagnostic: u8) -> ClearRequest {
        ClearRequest { cause, diagnostic, failed: self.params.cleared_at }
    }

    fn request_clear(&mut self, clear: ClearRequest, out: &mut Effects) {
        self.clear_queues(out);
        self.state = State::AwaitingClearConfirmation;
        let ClearRequest { cause, diagnostic, .. } = clear;
        let facilities = clear.facilities();
        out.transmit.push(self.packet(PacketBody::ClearRequest { cause, diagnostic, facilities }));
        out.timers.timer = Some(TimerChange::Start(self.params.t3));
        out.timers.idle = Some(TimerChange::Stop);
    }

    /// Data to send, in one packet when it fits or the call has
    /// `MESSAGE_PER_PACKET`, and otherwise in several, all but the
    /// last marked M: queued, and sent while the window has room and
    /// the far end is not busy.
    pub fn send(&mut self, data: Bytes, qualified: bool) -> Effects {
        self.send_piece(Piece { data, qualified, more: false })
    }

    pub fn send_piece(&mut self, piece: Piece) -> Effects {
        let mut out = Effects::default();
        if self.takes_data() {
            self.outbox.push(piece, self.params.cut_at());
            self.kick(&mut out);
        }
        out
    }

    fn takes_data(&self) -> bool {
        self.goodbye.is_none()
            && !matches!(self.state, State::Ready | State::AwaitingClearConfirmation)
    }

    pub fn write(&mut self, now: Instant, data: Bytes) -> Effects {
        let takes_data = self.takes_data();
        match &mut self.outbox.stream {
            Some(stream) => {
                if takes_data {
                    stream.write(now, data);
                }
                Effects::default()
            }
            None => self.send(data, false),
        }
    }

    pub fn flush(&mut self) -> Effects {
        if let Some(stream) = &mut self.outbox.stream {
            stream.flush();
        }
        Effects::default()
    }

    pub fn cut(&mut self, now: Instant) -> Effects {
        let mut out = Effects::default();
        self.send_while_able(&mut out, |call| call.next_piece().or_else(|| call.next_frame(now)));
        out
    }

    pub fn interrupt(&mut self, data: InterruptData) -> Result<Effects, InterruptRefused> {
        if self.params.has(Workarounds::NO_INTERRUPTS) {
            return Err(InterruptRefused::NoInterrupts);
        }
        if self.state != State::DataTransfer || self.goodbye.is_some() {
            return Err(InterruptRefused::NotReady);
        }
        Ok(self.pass_interrupt(data))
    }

    pub fn pass_interrupt(&mut self, data: InterruptData) -> Effects {
        let mut out = Effects::default();
        if matches!(self.state, State::DataTransfer | State::AwaitingResetConfirmation)
            && self.goodbye.is_none()
        {
            self.interrupts.waiting.push_back(data);
            self.send_next_interrupt(&mut out);
        }
        out
    }

    fn send_next_interrupt(&mut self, out: &mut Effects) {
        if self.state == State::DataTransfer
            && !self.interrupts.out
            && let Some(data) = self.interrupts.waiting.pop_front()
        {
            self.interrupts.out = true;
            out.transmit.push(self.packet(PacketBody::Interrupt { data }));
        }
    }

    pub fn discard_unsent(&mut self) {
        if !self.params.has(Workarounds::RESEND_AFTER_RESET) {
            self.outbox.clear();
            self.interrupts.waiting.clear();
        }
    }

    pub fn may_be_reset(&self) -> bool {
        matches!(self.state, State::DataTransfer | State::AwaitingResetConfirmation)
            && self.goodbye.is_none()
    }

    pub fn reset_with_partner(&mut self, cause: ResetCause, diagnostic: u8) -> Effects {
        let mut out = Effects::default();
        self.discard_unsent();
        if self.state == State::DataTransfer {
            self.reset(cause, diagnostic, &mut out);
        }
        out
    }

    pub fn on_unreadable(&mut self, unreadable: Unreadable) -> Effects {
        let mut out = Effects::default();
        if self.fits_state(unreadable.received(), &mut out) {
            self.refuse_unreadable(unreadable, &mut out);
        }
        self.after_packet(&mut out);
        out
    }

    fn refuse_unreadable(&mut self, unreadable: Unreadable, out: &mut Effects) {
        match unreadable {
            Unreadable::DeliveryConfirmation => {
                let cause = ResetCause::IncompatibleDestination;
                let causes = ResetCauses { far_end: cause, session: cause };
                self.reset_or_clear(causes, INVALID_GENERAL_FORMAT_IDENTIFIER, out);
            }
            Unreadable::InterruptTooShort => self.reset_for_error(PACKET_TOO_SHORT, out),
            Unreadable::InterruptTooLong => self.reset_for_error(PACKET_TOO_LONG, out),
            Unreadable::CallRequest { diagnostic } if self.state == State::Ready => {
                self.clearing = None;
                self.request_clear(self.failed_here(Cause::LocalProcedure, diagnostic), out);
            }
            Unreadable::CallRequest { diagnostic } => self.clear_for_error(diagnostic, out),
            Unreadable::Unidentifiable | Unreadable::NoType => {}
        }
    }

    /// Whether the session has room: none, and the far end is told
    /// RNR; room again, and it is told RR.
    pub fn room(&mut self, has_room: bool) -> Effects {
        let mut out = Effects::default();
        self.kept_without_room = if has_room { None } else { self.kept_without_room.or(Some(0)) };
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

    pub fn interrupt_unconfirmed(&self) -> bool {
        self.interrupt_in == InterruptIn::Unconfirmed
    }

    pub fn confirm_interrupt(&mut self) -> Effects {
        let mut out = Effects::default();
        let was = std::mem::replace(&mut self.interrupt_in, InterruptIn::NoneIn);
        if was == InterruptIn::Unconfirmed {
            out.transmit.push(self.packet(PacketBody::InterruptConfirmation));
        }
        out
    }

    /// A packet on this call's channel.
    pub fn on_packet(&mut self, packet: &Packet) -> Effects {
        let mut out = Effects::default();
        if self.fits_state(Received::from(&packet.body), &mut out) {
            self.take(&packet.body, &mut out);
        }
        self.after_packet(&mut out);
        out
    }

    fn fits_state(&mut self, received: Received, out: &mut Effects) -> bool {
        if self.confirms_what_crossed(received, out) {
            return false;
        }
        match annex_c::action(self.state, received) {
            Action::Take | Action::NewCall | Action::CallCollision => return true,
            Action::Discard => {}
            Action::Clear { diagnostic } => self.clear_for_error(diagnostic, out),
            Action::Reset { diagnostic } => self.reset_for_error(diagnostic, out),
        }
        false
    }

    fn confirms_what_crossed(&mut self, received: Received, out: &mut Effects) -> bool {
        match (self.state, self.crossed) {
            (State::Ready, Some(Crossed::Clears)) if received == Received::ClearConfirmation => {
                self.crossed = None;
                out.timers.timer = Some(TimerChange::Stop);
                true
            }
            (State::DataTransfer, Some(Crossed::Resets)) => {
                self.crossed = None;
                received == Received::ResetConfirmation
            }
            _ => false,
        }
    }

    fn take(&mut self, body: &PacketBody, out: &mut Effects) {
        match body {
            PacketBody::CallAccepted => {
                self.state = State::DataTransfer;
                out.timers.timer = Some(TimerChange::Stop);
                out.timers.idle = self.idle_start();
                out.timers.goodbye = self.goodbye_start();
                out.tell(Indication::Connected);
            }
            PacketBody::ClearRequest { cause, diagnostic, facilities } => {
                self.on_clear_request(*cause, *diagnostic, failed_at(facilities), out);
            }
            PacketBody::ClearConfirmation => self.end(out, self.clearing),
            PacketBody::ResetRequest { .. } if self.state == State::AwaitingResetConfirmation => {
                self.resets_crossed(out);
            }
            PacketBody::ResetRequest { cause, diagnostic } => {
                self.on_reset_request(*cause, *diagnostic, out);
            }
            PacketBody::ResetConfirmation => self.reset_done(out),
            body => self.on_data_interrupt_or_flow_control(body, out),
        }
    }

    fn after_packet(&mut self, out: &mut Effects) {
        self.send_next_interrupt(out);
        self.kick(out);
        if let Some(clear) = self.goodbye
            && self.owed() == 0
        {
            self.clear_as_asked(clear, out);
        }
    }

    fn on_clear_request(
        &mut self,
        cause: Cause,
        diagnostic: u8,
        failed: Option<Failed>,
        out: &mut Effects,
    ) {
        let why = match self.state {
            State::Ready => None,
            State::AwaitingClearConfirmation => return self.clears_crossed(out),
            State::AwaitingCallAccepted => Some(Closed::Refused { cause, diagnostic, failed }),
            State::DataTransfer
            | State::AwaitingResetConfirmation
            | State::DeferredCallAcceptance => Some(Closed::Peer { cause, diagnostic, failed }),
        };
        out.transmit.push(self.packet(PacketBody::ClearConfirmation));
        if self.state != State::Ready {
            self.end(out, why);
        }
    }

    fn clears_crossed(&mut self, out: &mut Effects) {
        self.end(out, self.clearing);
        if self.params.has(Workarounds::CONFIRMS_COLLISIONS) {
            self.crossed = Some(Crossed::Clears);
            out.timers.timer = None;
        }
    }

    fn resets_crossed(&mut self, out: &mut Effects) {
        self.reset_done(out);
        if self.params.has(Workarounds::CONFIRMS_COLLISIONS) {
            self.crossed = Some(Crossed::Resets);
        }
    }

    fn on_reset_request(&mut self, cause: ResetCause, diagnostic: u8, out: &mut Effects) {
        if !self.hand_over(Indication::Reset { cause, diagnostic }, out) {
            return;
        }
        out.transmit.push(self.packet(PacketBody::ResetConfirmation));
        self.after_reset(refuses_the_packet(diagnostic));
        self.zero();
        out.timers.timer = Some(TimerChange::Stop);
        out.timers.idle = self.idle_start();
    }

    fn on_data_interrupt_or_flow_control(&mut self, body: &PacketBody, out: &mut Effects) {
        match body {
            PacketBody::Rr { nr } | PacketBody::Rnr { nr } | PacketBody::Rej { nr } => {
                self.on_flow_control(body, *nr, out);
            }
            PacketBody::Data { ns, nr, q, more, data } => {
                self.on_data(DataPacket { ns: *ns, nr: *nr, q: *q, more: *more, data }, out);
            }
            PacketBody::Interrupt { .. } if self.interrupt_unconfirmed() => {
                self.reset_for_error(UNAUTHORIZED_INTERRUPT, out);
            }
            PacketBody::Interrupt { data } => {
                self.interrupt_in = InterruptIn::Unconfirmed;
                out.timers.idle = self.idle_start();
                out.tell(Indication::Interrupt(data.clone()));
            }
            PacketBody::InterruptConfirmation => self.on_interrupt_confirmation(out),
            _ => {}
        }
    }

    fn on_interrupt_confirmation(&mut self, out: &mut Effects) {
        if std::mem::take(&mut self.interrupts.out) {
            out.tell(Indication::InterruptConfirmed);
            out.timers.goodbye = self.goodbye_start();
        } else {
            self.reset_for_error(UNAUTHORIZED_INTERRUPT_CONFIRMATION, out);
        }
    }

    fn on_data(&mut self, packet: DataPacket<'_>, out: &mut Effects) {
        let DataPacket { ns, nr, q, more, data } = packet;
        if data.len() > self.params.paclen.get() && !self.params.has(Workarounds::LONG_DATA_PACKETS)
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

    fn acknowledge(&mut self, nr: Seq<Mod8>, out: &mut Effects) -> Result<(), Unacknowledgeable> {
        if self.window.acknowledge(nr)? > 0 {
            self.rejects = 0;
            out.timers.goodbye = self.goodbye_start();
        }
        Ok(())
    }

    fn takes(&self, ns: Seq<Mod8>) -> bool {
        ns == self.vr && ns.distance_from(self.vl) < self.params.window.get()
    }

    fn on_flow_control(&mut self, body: &PacketBody, nr: Seq<Mod8>, out: &mut Effects) {
        if self.acknowledge(nr, out).is_err() {
            return self.reset_for_error(INVALID_PR, out);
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
        // sequence at all.
        if self.rejects >= MODULUS {
            let cause = ResetCause::DteOriginated;
            if self.hand_over(Indication::Reset { cause, diagnostic: 0 }, out) {
                self.reset(cause, 0, out);
            }
            return;
        }
        self.rejects += 1;
        self.requeue();
    }

    fn on_next_data(&mut self, data: Indication, out: &mut Effects) {
        if !self.hand_over(data, out) {
            return;
        }
        out.timers.idle = self.idle_start();
        self.resets_since_data = 0;
        self.vr = self.vr.next();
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

    fn hand_over(&mut self, what: Indication, out: &mut Effects) -> bool {
        if self.kept_without_room == Some(KEPT_WITHOUT_ROOM) {
            let cause = Cause::NetworkCongestion;
            self.clear_as_asked(ClearRequest { cause, diagnostic: 0, failed: None }, out);
            return false;
        }
        self.kept_without_room = self.kept_without_room.map(|kept| kept + 1);
        out.tell(what);
        true
    }

    /// The state's timer ran out: T1 or T2, and the call is cleared,
    /// to end as timed out; T3, and it is gone, as what it was cleared
    /// for; the hold-back, and the acknowledgment goes.
    pub fn timer_expired(&mut self) -> Effects {
        let mut out = Effects::default();
        match self.state {
            State::AwaitingCallAccepted | State::AwaitingResetConfirmation => {
                // The far end answering this clear does not make it
                // ours: the call timed out, and the session is told so.
                self.clear_now(HANGING_UP, Closed::Timeout, &mut out);
            }
            State::AwaitingClearConfirmation => self.end(&mut out, self.clearing),
            State::DataTransfer => {
                if self.ack_pending {
                    self.enquiry_response(&mut out);
                }
            }
            State::Ready => self.crossed = None,
            State::DeferredCallAcceptance => {}
        }
        out
    }

    /// The idle timer ran out: the call is cleared.
    pub fn idle_expired(&mut self) -> Effects {
        let mut out = Effects::default();
        self.clear_now(HANGING_UP, Closed::Idle, &mut out);
        out
    }

    pub fn goodbye_expired(&mut self) -> Effects {
        let mut out = Effects::default();
        if let Some(clear) = self.goodbye {
            self.clear_now(clear, Closed::Timeout, &mut out);
        }
        out
    }

    // --- the SDL's boxes ---

    /// Send from the outbox while the window has room and the far
    /// end is not busy (Linux rose_kick).
    fn kick(&mut self, out: &mut Effects) {
        self.send_while_able(out, Self::next_piece);
    }

    fn can_send(&self) -> bool {
        self.state == State::DataTransfer && !self.peer_busy && !self.window.is_full()
    }

    fn send_while_able(&mut self, out: &mut Effects, next: impl Fn(&mut Self) -> Option<Piece>) {
        let before = self.window.vs();
        while self.can_send()
            && let Some(piece) = next(self)
            && let Ok(ns) = self.window.send(piece.clone())
        {
            out.transmit.push(self.packet(PacketBody::Data {
                ns,
                nr: self.vr,
                q: piece.qualified,
                more: piece.more,
                data: piece.data,
            }));
        }
        if self.window.vs() == before {
            return;
        }
        out.timers.idle = self.idle_start();
        self.vl = self.vr;
        if self.ack_pending {
            self.ack_pending = false;
            out.timers.timer = Some(TimerChange::Stop);
        }
    }

    fn next_piece(&mut self) -> Option<Piece> {
        if let Some(piece) = self.again.pop_front() {
            self.sent_again += 1;
            return Some(piece);
        }
        self.outbox.next_piece(&self.params)
    }

    fn next_frame(&mut self, now: Instant) -> Option<Piece> {
        self.outbox.next_frame(now, self.stream_paclen(), self.link_for_stream())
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
        self.window.restart();
        self.again.clear();
        self.outbox.drop_rest_of_message();
    }

    /// What was sent and not acknowledged goes again from V(A)
    /// (rose_requeue_frames).
    fn requeue(&mut self) {
        let mut again = self.window.withdraw();
        again.append(&mut self.again);
        self.again = again;
    }

    /// An N(R) that acknowledges nothing, or an N(S) out of sequence:
    /// RESET REQUEST, T2.
    fn reset_for_error(&mut self, diagnostic: u8, out: &mut Effects) {
        let causes = ResetCauses {
            far_end: ResetCause::LocalProcedure,
            session: ResetCause::RemoteProcedure,
        };
        self.reset_or_clear(causes, diagnostic, out);
    }

    fn reset_or_clear(&mut self, causes: ResetCauses, diagnostic: u8, out: &mut Effects) {
        if self.params.reset_limit.is_some_and(|limit| self.resets_since_data >= limit.get()) {
            return self.clear_for_error(diagnostic, out);
        }
        if self.hand_over(Indication::Reset { cause: causes.session, diagnostic }, out) {
            self.resets_since_data = self.resets_since_data.saturating_add(1);
            if self.ack_pending {
                self.enquiry_response(out);
            }
            self.reset(causes.far_end, diagnostic, out);
        }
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
        self.state = State::DataTransfer;
        out.timers.timer = Some(TimerChange::Stop);
        out.timers.idle = self.idle_start();
    }

    /// The call is over: no timers, nothing queued, the session told.
    fn end(&mut self, out: &mut Effects, why: Option<Closed>) {
        self.state = State::Ready;
        self.clear_queues(out);
        out.timers.timer = Some(TimerChange::Stop);
        out.timers.idle = Some(TimerChange::Stop);
        if let Some(why) = why {
            out.tell(Indication::Closed(why));
        }
    }

    /// Nothing waiting, nothing out, and so no goodbye waiting on
    /// either (rose_clear_queues).
    fn clear_queues(&mut self, out: &mut Effects) {
        self.outbox.clear();
        self.again.clear();
        self.interrupts = Interrupts::default();
        self.interrupt_in = InterruptIn::NoneIn;
        self.window.restart();
        self.crossed = None;
        if self.goodbye.take().is_some() {
            out.timers.goodbye = Some(TimerChange::Stop);
        }
    }

    fn zero(&mut self) {
        self.interrupts = Interrupts::default();
        self.interrupt_in = InterruptIn::NoneIn;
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
