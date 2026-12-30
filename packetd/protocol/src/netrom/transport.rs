// SPDX-License-Identifier: ISC

//! The NET/ROM circuit: a connection between two nodes' users, above
//! the network layer and below the session.
//!
//! A circuit is named at each end by an index and an id; every frame
//! on it names the far end's pair, and a connect request names the
//! requester's, which the acknowledgment answers with the acceptor's
//! in its sequence bytes.  Data goes in 8-bit sequence numbers under
//! a window of at most 127: V(S) is the next to send, V(A) the oldest
//! unacknowledged, V(R) the next expected.  A frame out of order but
//! within the window is kept for resequencing and answered at once
//! with a NAK, once for each gap, as JNOS2's naksent has it: the next
//! NAK waits until a frame is delivered in order.  It asks for the
//! first unacknowledged frame only (a lost NAK is T1's to recover
//! from); a frame
//! outside the window is an old duplicate, answered with an
//! acknowledgment so a peer whose acknowledgment was lost moves on.
//! Acknowledgments ride on information frames when there is one to
//! send, and otherwise wait T2 (so several frames share one) unless
//! the receive window is full.  Choke says stop: a peer's choke holds
//! our sends until it clears it or T1, or the busy time where one is
//! set, gives up waiting, and our own
//! choke, set when the consumer has no room, goes out at once and is
//! withdrawn the same way.
//!
//! T1 is the retransmission timer, from a Jacobson/Karels estimate of
//! the round trip; each expiry sends everything unacknowledged again,
//! and after N2 expiries with nothing acknowledged the circuit is
//! closed with a disconnect request as courtesy.  A retransmitted
//! frame's round trip is not measured, and each expiry doubles T1, up
//! to 2^4 and 600 s, until a round trip is measured again (Karn, as
//! RFC 6298 and JNOS2's backoff level have it).
//!
//! The machine is sans-IO: it is told the time and returns
//! [`Effects`]: frames for the network layer, at most one change per
//! timer, and indications for the session.  The circuit is gone
//! exactly when a [`Indication::Closed`] has been given.
//! [`Circuits`] finds a frame's circuit by our index and id, and a
//! connect request's by the origin node and the requester's pair, so
//! a request sent again gets its acknowledgment again.
//!
//! Model: docs/packetd/formal/netrom_circuit.tla.

use std::collections::btree_map::{Entry, VacantEntry};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::num::{NonZeroU8, NonZeroUsize};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use bytes::Bytes;

use crate::ax25::timer::JacobsonKarels;
use crate::seq::{Mod256, ReceiveWindow, Unacknowledged};
use crate::stream::{self, Stream};
use crate::timers::{Attempt, TimerChange};
use crate::waiting::Waiting;
use urf::netrom::codec::header::{CircuitT1, ConnectAckInfo, ConnectRequestInfo, TransportHeader};
use urf::station;
use urf_protocol::netrom::Opcode;
use urf_protocol::seq::{Seq, SequenceNumbers};

// ---------------------------------------------------------------------------
// Names and parameters
// ---------------------------------------------------------------------------

/// One end's name for a circuit: an index and an id.  The id tells
/// one use of an index from the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CircuitId {
    /// The index.
    pub index: u8,
    /// Which use of the index.
    pub id: u8,
}

impl CircuitId {
    /// The name with this index and id.
    pub const fn new(index: u8, id: u8) -> Self {
        Self { index, id }
    }
}

impl fmt::Display for CircuitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.index, self.id)
    }
}

const NAMES: usize = 256 * 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Full;

/// Names circuits, each unlike the last: the index goes round, the id
/// goes round skipping zero, which on the wire means no circuit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Allocator {
    next_index: u8,
    next_id: u8,
}

impl Default for Allocator {
    fn default() -> Self {
        Self { next_index: 1, next_id: 1 }
    }
}

impl Allocator {
    pub(crate) fn candidates(&mut self) -> impl Iterator<Item = CircuitId> + '_ {
        std::iter::repeat_with(|| self.advance()).take(NAMES)
    }

    /// The next name.
    fn advance(&mut self) -> CircuitId {
        let named = CircuitId::new(self.next_index, self.next_id);
        self.next_index = self.next_index.wrapping_add(1);
        self.next_id = match self.next_id.wrapping_add(1) {
            0 => 1,
            id => id,
        };
        named
    }
}

/// A window: 1 to 127 frames unacknowledged at once, the protocol's
/// bound.
pub type Window = crate::seq::Window<127>;

/// The most of a far end's T1 a circuit takes, as LinBPQ takes no more
/// than 300 s of a caller's (L4Code.c:2103-2108).
const LINBPQ_MAX_T1: Duration = Duration::from_secs(300);

const TAKEN_WHILE_CHOKED: u8 = 127;

/// The far end's T1 a circuit takes: one its connect request said, of
/// a second up to LinBPQ's 300 s.
fn far_ends_t1(request: &ConnectRequestInfo) -> Option<Duration> {
    request
        .t1
        .map(CircuitT1::duration)
        .filter(|t1| (Duration::from_secs(1)..=LINBPQ_MAX_T1).contains(t1))
}

/// How a circuit is run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Params {
    /// The window proposed when connecting and the most accepted.
    pub window: Window,
    /// The most information in one frame; more is split, with
    /// more-follows set on every piece but the last.
    pub paclen: NonZeroUsize,
    /// T1 expiries before the circuit is given up.
    pub n2: u8,
    /// How long an acknowledgment waits for a frame to ride on.
    pub ack_delay: Duration,
    /// The least T1 is, whatever the round trip measured, and what it
    /// is before one has been.
    pub min_rto: Duration,
    /// The most T1 backs off to.
    pub max_rto: Duration,
    pub busy: Option<Duration>,
    pub idle: Option<Duration>,
}

// ---------------------------------------------------------------------------
// What a transition produces
// ---------------------------------------------------------------------------

/// A frame for the network layer: the transport header and what
/// follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// The transport header.
    pub header: TransportHeader,
    /// What follows the header.
    pub info: Bytes,
}

/// At most one change per timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Timers {
    /// Retransmission.
    pub t1: Option<TimerChange>,
    /// The delayed acknowledgment.
    pub t2: Option<TimerChange>,
    pub busy: Option<TimerChange>,
    pub idle: Option<TimerChange>,
}

/// Why a circuit is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum Closed {
    /// The far end refused the connect request.
    #[strum(serialize = "refused")]
    Refused,
    /// The far end asked.
    #[strum(serialize = "disconnected by the far end")]
    Peer,
    #[strum(serialize = "reset by the far end")]
    Reset,
    /// We asked, and it is done.
    #[strum(serialize = "disconnected")]
    Local,
    /// N2 expiries of T1 with no answer.
    #[strum(serialize = "no answer")]
    Timeout,
    #[strum(serialize = "idle")]
    Idle,
    #[strum(serialize = "no way to the far end")]
    CutOff,
}

/// A node's user asks for a circuit; `accept` or `refuse` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked {
    /// The node asking.
    pub node: station::Id,
    /// The user asking.
    pub user: station::Id,
    /// The window proposed.
    pub window: Window,
}

/// What the session is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indication {
    /// Our request was taken, at this window.
    Connected {
        /// The window agreed.
        window: Window,
    },
    /// A frame's information, in order.
    Data {
        /// The information.
        data: Bytes,
        /// Whether more of the same message follows.
        more_follows: bool,
    },
    /// The circuit is gone.
    Closed(Closed),
}

/// What a transition produces.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[must_use = "ignoring effects loses transmissions and timer updates"]
pub struct Effects {
    /// The frames to send.
    pub transmit: Vec<Outgoing>,
    /// The timers to start and stop.
    pub timers: Timers,
    /// What the session is told.
    pub indications: Vec<Indication>,
}

impl Effects {
    fn send(&mut self, header: TransportHeader, info: Bytes) {
        self.transmit.push(Outgoing { header, info });
    }

    fn tell(&mut self, indication: Indication) {
        self.indications.push(indication);
    }
}

// ---------------------------------------------------------------------------
// The circuit
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FarNode {
    node: station::Id,
    speaking: Option<station::Id>,
}

impl FarNode {
    fn asking(node: station::Id) -> Self {
        Self { node, speaking: Some(node) }
    }

    fn asked(node: station::Id) -> Self {
        Self { node, speaking: None }
    }

    fn knows(self, origin: station::Id) -> bool {
        origin == self.node || self.speaking == Some(origin)
    }

    fn hears(&mut self, origin: station::Id, opcode: Opcode) -> bool {
        let acknowledged_by_the_node = opcode == Opcode::ConnectAck && origin == self.node;
        if self.speaking.is_none() && !acknowledged_by_the_node {
            self.speaking = Some(origin);
        }
        self.knows(origin)
    }
}

/// Where the circuit is, and what only that place knows: the far
/// end's name for the circuit once it has said, and our request
/// while it is the thing being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Our connect request is out, to send again on T1.  What the
    /// session writes meanwhile waits for the circuit.
    AwaitingAck {
        request: ConnectRequestInfo,
    },
    /// The far end's connect request waits on the session.
    AwaitingAccept {
        remote: CircuitId,
        proposed: Window,
    },
    Connected {
        remote: CircuitId,
    },
    /// Our disconnect request is out.
    AwaitingDisconnectAck {
        remote: CircuitId,
    },
    Closed,
}

/// A frame's information and whether more of its message follows:
/// sent and not yet acknowledged, or received ahead of V(R).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    more_follows: bool,
    data: Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Sent {
    held: Held,
    messages: usize,
}

impl From<Held> for Sent {
    fn from(held: Held) -> Self {
        let messages = usize::from(!held.more_follows);
        Self { held, messages }
    }
}

impl From<stream::Frame> for Sent {
    fn from(frame: stream::Frame) -> Self {
        let held = Held { more_follows: false, data: frame.data };
        Self { held, messages: frame.writes }
    }
}

#[derive(Debug, Clone)]
enum Outbox {
    Packets(VecDeque<Waiting>),
    Stream(Stream),
}

impl Outbox {
    fn unsent(&self) -> usize {
        match self {
            Self::Packets(waiting) => waiting.len(),
            Self::Stream(stream) => stream.unsent(),
        }
    }

    fn clear(&mut self) {
        match self {
            Self::Packets(waiting) => waiting.clear(),
            Self::Stream(stream) => stream.clear(),
        }
    }
}

/// One end of a NET/ROM circuit.
///
/// Five of the booleans are the model's variables (goodbye,
/// peer_choked, choked, t1_running and t2_running: goodbye,
/// peer_choked, choked, t1 and t2 in netrom_circuit.tla), each set and
/// cleared by its own event; none is a state of another, so they are
/// not an enum.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct Circuit {
    local: CircuitId,
    local_node: station::Id,
    /// The node at the far end.
    far: FarNode,
    may_ask_again: Option<station::Id>,
    state: State,
    params: Params,
    /// The window in force once connected.
    window: Window,

    // Sending.
    /// What is out: V(A) to V(S) and the frames between them.
    unacked: Unacknowledged<Mod256, Sent>,
    /// What the window has not taken yet.
    outbox: Outbox,
    carried: NonZeroUsize,
    stream_carried: NonZeroUsize,
    /// Set when the session has said it is done.  Nothing it writes
    /// after is taken, and the disconnect request waits until the far
    /// end has taken everything it wrote, since the far end would never
    /// see what it had not acknowledged.
    goodbye: bool,
    ends_as: Closed,
    peer_choked: bool,
    /// The frame whose round trip is being measured, and since when.
    measuring: Option<(Seq<Mod256>, Instant)>,
    rtt: JacobsonKarels,
    /// T1 until a round trip is measured, within our floor and cap: the
    /// far end's T1 where its connect request said one (LinBPQ's).
    far_t1: Option<Duration>,
    /// T1 expiries in a row with nothing acknowledged, against N2.
    retries: u8,
    /// T1 expiries since a round trip was last measured: T1 doubles
    /// for each (Karn), whatever was acknowledged meanwhile.
    backoff: u8,
    /// NAK-driven resends in a row with nothing acknowledged since,
    /// bounded by N2 as T1 expiries are.
    naks: u8,
    sent_again: u64,
    messages_acknowledged: u64,
    t1_running: bool,

    // Receiving.
    /// V(R), and the frames ahead of it kept until the gap before them
    /// fills.  Every frame is taken as it arrives, so the window's
    /// read cursor stays at V(R), but while we are choked and have taken
    /// `TAKEN_WHILE_CHOKED`.
    reseq: ReceiveWindow<Mod256, Held>,
    /// V(R) as last told to the far end.
    last_acked: Seq<Mod256>,
    choked: bool,
    taken_while_choked: u8,
    t2_running: bool,
    nak_sent: bool,
}

/// An empty send window `window` wide.
fn sending(window: Window) -> Unacknowledged<Mod256, Sent> {
    Unacknowledged::new(Mod256, window.into()).expect("a window is one to 127")
}

/// An empty receive window `window` wide, expecting frame zero.
fn receiving(window: Window) -> ReceiveWindow<Mod256, Held> {
    ReceiveWindow::new(window.get(), Seq::zero(Mod256))
}

impl Circuit {
    fn new(
        local: CircuitId,
        local_node: station::Id,
        far: FarNode,
        state: State,
        params: Params,
    ) -> Self {
        let rtt = JacobsonKarels::new(params.max_rto);
        Self {
            local,
            local_node,
            far,
            may_ask_again: None,
            state,
            window: params.window,
            reseq: receiving(params.window),
            unacked: sending(params.window),
            params,
            outbox: Outbox::Packets(VecDeque::new()),
            carried: NonZeroUsize::MAX,
            stream_carried: NonZeroUsize::MAX,
            goodbye: false,
            ends_as: Closed::Local,
            peer_choked: false,
            measuring: None,
            rtt,
            far_t1: None,
            retries: 0,
            backoff: 0,
            naks: 0,
            sent_again: 0,
            messages_acknowledged: 0,
            t1_running: false,
            last_acked: Seq::zero(Mod256),
            choked: false,
            taken_while_choked: 0,
            t2_running: false,
            nak_sent: false,
        }
    }

    /// Ask `node` for a circuit for `user`, from our node `origin`.
    pub fn connect(
        local: CircuitId,
        node: station::Id,
        user: station::Id,
        origin: station::Id,
        params: Params,
    ) -> (Self, Effects) {
        let request = ConnectRequestInfo {
            window: params.window.get(),
            user,
            node: origin,
            t1: Some(CircuitT1::whole_seconds(params.min_rto)),
        };
        let mut circuit =
            Self::new(local, origin, FarNode::asked(node), State::AwaitingAck { request }, params);
        let mut effects = Effects::default();
        circuit.send_request(&mut effects, &request);
        circuit.start_t1(&mut effects);
        (circuit, effects)
    }

    /// A connect request from `node`, to answer with `accept` or
    /// `refuse`.
    pub fn answer(
        local: CircuitId,
        node: station::Id,
        dialled: station::Id,
        header: &TransportHeader,
        request: &ConnectRequestInfo,
        params: Params,
    ) -> (Self, Asked) {
        let proposed = Window::new(request.window).unwrap_or(params.window);
        let remote = CircuitId::new(header.circuit_index(), header.circuit_id());
        let mut circuit = Self::new(
            local,
            dialled,
            FarNode::asking(node),
            State::AwaitingAccept { remote, proposed },
            params,
        );
        circuit.far_t1 = far_ends_t1(request);
        circuit.may_ask_again = Some(request.user);
        let asked = Asked { node: request.node, user: request.user, window: proposed };
        (circuit, asked)
    }

    pub fn awaits_accept(&self) -> bool {
        matches!(self.state, State::AwaitingAccept { .. })
    }

    /// This end's name for the circuit.
    pub fn local(&self) -> CircuitId {
        self.local
    }

    /// The far end's name for the circuit, once it has said.
    pub fn remote(&self) -> Option<CircuitId> {
        match self.state {
            State::AwaitingAccept { remote, .. }
            | State::Connected { remote, .. }
            | State::AwaitingDisconnectAck { remote } => Some(remote),
            State::AwaitingAck { .. } | State::Closed => None,
        }
    }

    /// Whether a reset naming `pair` is for this circuit: the far end's
    /// name for it once it has said, and until then ours, which our
    /// connect request named, as Linux finds a reset by its own name.
    fn named_by_reset(&self, pair: CircuitId) -> bool {
        match self.state {
            State::AwaitingAck { .. } => self.local == pair,
            _ => self.remote() == Some(pair),
        }
    }

    fn acknowledged_by_another(&self, header: &TransportHeader) -> bool {
        header.opcode() == Opcode::ConnectAck
            && !header.is_connection_refused()
            && self.remote().is_some_and(|remote| remote != acknowledging(header))
    }

    fn is_asked_again(&self, dialled: station::Id, user: station::Id) -> bool {
        self.local_node == dialled && self.may_ask_again == Some(user)
    }

    pub fn local_node(&self) -> station::Id {
        self.local_node
    }

    /// The node at the far end.
    pub fn remote_node(&self) -> station::Id {
        self.far.node
    }

    /// Gone: a `Closed` indication was given.
    pub fn is_closed(&self) -> bool {
        self.state == State::Closed
    }

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn attempt(&self) -> Option<Attempt> {
        matches!(self.state, State::AwaitingAck { .. }).then(|| Attempt {
            number: u16::from(self.retries) + 1,
            of: u16::from(self.params.n2) + 1,
        })
    }

    pub fn retries(&self) -> u8 {
        self.retries
    }

    /// Pieces waiting for the window.
    pub fn queued(&self) -> usize {
        let pieces = |waiting: &Waiting| waiting.pieces(waiting.longest_piece(self.carried));
        match &self.outbox {
            Outbox::Packets(waiting) => waiting.iter().map(pieces).sum(),
            Outbox::Stream(stream) => stream.full_frames(self.stream_paclen()),
        }
    }

    /// Frames sent and not acknowledged.
    pub fn outstanding(&self) -> u8 {
        self.unacked.outstanding()
    }

    pub fn unsent(&self) -> usize {
        self.outbox.unsent()
    }

    pub fn sequence(&self) -> SequenceNumbers {
        SequenceNumbers::new(self.unacked.vs(), self.reseq.vr(), self.unacked.va())
    }

    pub fn messages_acknowledged(&self) -> u64 {
        self.messages_acknowledged
    }

    pub fn sent_again(&self) -> u64 {
        self.sent_again
    }

    pub fn round_trip(&self) -> Option<Duration> {
        self.rtt.srtt()
    }

    pub fn params(&self) -> &Params {
        &self.params
    }

    pub fn paclen(&self) -> NonZeroUsize {
        self.params.paclen.min(self.carried)
    }

    fn stream_paclen(&self) -> NonZeroUsize {
        self.paclen().min(self.stream_carried)
    }

    pub fn fit(&mut self, carried: NonZeroUsize) {
        self.carried = carried;
    }

    pub fn fit_stream(&mut self, carried: NonZeroUsize) {
        self.stream_carried = carried;
    }

    pub fn send_as_stream(&mut self, hold_limit: Duration) {
        self.outbox = Outbox::Stream(Stream::new(hold_limit));
    }

    pub fn set_hold_limit(&mut self, hold_limit: Duration) {
        if let Outbox::Stream(stream) = &mut self.outbox {
            stream.set_hold_limit(hold_limit);
        }
    }

    pub fn cut_size(&self) -> Option<NonZeroUsize> {
        matches!(self.outbox, Outbox::Stream(_)).then(|| self.stream_paclen())
    }

    pub fn next_cut(&self) -> Option<Instant> {
        match &self.outbox {
            Outbox::Packets(_) => None,
            Outbox::Stream(stream) => stream.due_at(self.stream_paclen(), self.link_for_stream()),
        }
    }

    pub fn at_once(&self) -> NonZeroU8 {
        self.unacked.at_once()
    }

    pub fn retune(&mut self, now: Instant, params: Params) -> Effects {
        let mut effects = Effects::default();
        let was = (self.params.idle, self.params.busy);
        self.run_as(params);
        let State::Connected { remote } = self.state else {
            return effects;
        };
        self.unacked.hold_at_most(self.params.window.min(self.window).into());
        if self.params.idle != was.0 {
            effects.timers.idle =
                Some(self.params.idle.map_or(TimerChange::Stop, TimerChange::Start));
        }
        if self.peer_choked && was.1.is_none() {
            effects.timers.busy = self.params.busy.map(TimerChange::Start);
        }
        self.pump(now, &mut effects, remote);
        effects
    }

    pub fn run_as(&mut self, params: Params) {
        if self.rtt.rto().is_none() {
            self.rtt = JacobsonKarels::new(params.max_rto);
        }
        self.params = params;
    }

    // --- what the session does ---

    /// Take the far end's request, at the smaller of the windows.
    pub fn accept(&mut self) -> Effects {
        let mut effects = Effects::default();
        let State::AwaitingAccept { remote, proposed } = self.state else {
            return effects;
        };
        let window = proposed.min(self.params.window);
        self.window = window;
        self.unacked = sending(window);
        self.reseq = receiving(window);
        self.state = State::Connected { remote };
        self.send_ack_of_request(&mut effects, remote);
        self.stir(&mut effects);
        effects
    }

    /// Refuse the far end's request: its acknowledgment with choke.
    pub fn refuse(&mut self) -> Effects {
        let mut effects = Effects::default();
        let State::AwaitingAccept { remote, .. } = self.state else {
            return effects;
        };
        let header = TransportHeader::new(
            remote.index,
            remote.id,
            self.local.index,
            self.local.id,
            Opcode::ConnectAck,
        )
        .with_flags(false, false, true);
        effects.send(header, Bytes::new());
        self.close(&mut effects, Closed::Local);
        effects
    }

    /// Data for the far end: split at paclen, sent as the window
    /// allows, the rest queued.  While our connect request is out, all
    /// of it is queued, to go once connected.
    pub fn send(&mut self, now: Instant, data: Bytes) -> Effects {
        let mut effects = Effects::default();
        if !self.takes_data() {
            return effects;
        }
        match &mut self.outbox {
            Outbox::Packets(waiting) => waiting.push_back(Waiting::new(self.params.paclen, data)),
            Outbox::Stream(stream) => stream.write(now, data),
        }
        let State::Connected { remote } = self.state else {
            return effects;
        };
        self.stir(&mut effects);
        self.pump(now, &mut effects, remote);
        effects
    }

    pub fn cut(&mut self, now: Instant) -> Effects {
        let mut effects = Effects::default();
        if let State::Connected { remote } = self.state {
            self.send_while_able(now, &mut effects, remote, |circuit| circuit.next_frame(now));
        }
        effects
    }

    pub fn flush(&mut self) -> Effects {
        if let Outbox::Stream(stream) = &mut self.outbox {
            stream.flush();
        }
        Effects::default()
    }

    /// Whether what the session writes is taken: while the circuit is
    /// made or being made, and not after the session's goodbye, which
    /// was the last thing it had to say.
    fn takes_data(&self) -> bool {
        !self.goodbye && matches!(self.state, State::Connected { .. } | State::AwaitingAck { .. })
    }

    /// Whether the consumer has room: no room is our choke, told to
    /// the far end at once, and room again withdraws it the same way.
    pub fn room(&mut self, has_room: bool) -> Effects {
        let mut effects = Effects::default();
        if self.choked == !has_room {
            return effects;
        }
        self.choked = !has_room;
        self.taken_while_choked = 0;
        self.take_received(&mut effects);
        if let State::Connected { remote, .. } = self.state {
            self.send_ack(&mut effects, remote, false);
        }
        effects
    }

    /// The far end has ended the circuit: it has no such circuit, or it
    /// refused or acknowledged a disconnect it was not asked for.  Asked
    /// to end it, the end is ours; otherwise it is the far end's.
    fn end(&mut self, effects: &mut Effects) {
        match self.state {
            State::AwaitingDisconnectAck { .. } => self.close(effects, self.ends_as),
            State::Connected { .. } | State::AwaitingAccept { .. } | State::AwaitingAck { .. } => {
                self.close(effects, Closed::Peer);
            }
            State::Closed => {}
        }
    }

    /// A reset: see [`Circuit::end`].
    fn on_reset(&mut self) -> Effects {
        let mut effects = Effects::default();
        if matches!(self.state, State::Connected { .. }) {
            self.close(&mut effects, Closed::Reset);
        } else {
            self.end(&mut effects);
        }
        effects
    }

    /// Bring the circuit down: at once, or once the far end has taken
    /// everything the session wrote.
    pub fn disconnect(&mut self) -> Effects {
        let mut effects = Effects::default();
        self.goodbye = true;
        if let Outbox::Stream(stream) = &mut self.outbox {
            stream.end();
        }
        match self.state {
            State::Connected { .. } | State::AwaitingAck { .. }
                if self.owed_to_the_far_end() > 0 => {}
            State::Connected { remote } => self.ask_to_disconnect(&mut effects, remote),
            State::AwaitingAck { .. } => self.close(&mut effects, Closed::Local),
            State::AwaitingAccept { .. } => return self.refuse(),
            State::AwaitingDisconnectAck { .. } | State::Closed => {}
        }
        effects
    }

    pub fn abort(&mut self) -> Effects {
        self.outbox.clear();
        let State::Connected { remote } = self.state else {
            return self.disconnect();
        };
        let mut effects = Effects::default();
        self.goodbye = true;
        self.taken_while_choked = 0;
        self.take_received(&mut effects);
        self.ask_to_disconnect(&mut effects, remote);
        effects
    }

    pub fn cut_off(&mut self) -> Effects {
        let mut effects = Effects::default();
        self.close(&mut effects, Closed::CutOff);
        effects
    }

    // --- what the far end does ---

    /// A frame for this circuit.
    pub fn on_frame(&mut self, now: Instant, header: &TransportHeader, info: Bytes) -> Effects {
        let mut effects = Effects::default();
        match (self.state, header.opcode()) {
            (_, Opcode::ConnectAck) if header.is_connection_refused() => {
                self.refused(&mut effects);
            }
            (State::AwaitingAck { .. }, Opcode::ConnectAck) => {
                self.on_connect_ack(now, &mut effects, header, &info);
            }
            (State::Connected { remote, .. }, Opcode::ConnectRequest) => {
                // Our acknowledgment was lost: the same answer again.
                self.send_ack_of_request(&mut effects, remote);
            }
            (State::Connected { remote, .. }, Opcode::Information) => {
                // Its data first, so what its acknowledgment makes us
                // send acknowledges it in turn.
                self.on_data(&mut effects, remote, header.tx_seq(), header.more_follows(), info);
                self.on_ack(
                    now,
                    &mut effects,
                    remote,
                    header.rx_seq(),
                    header.nak(),
                    header.choke(),
                );
            }
            (State::Connected { remote, .. }, Opcode::InformationAck) => {
                self.on_ack(
                    now,
                    &mut effects,
                    remote,
                    header.rx_seq(),
                    header.nak(),
                    header.choke(),
                );
            }
            (
                State::Connected { remote, .. }
                | State::AwaitingAccept { remote, .. }
                | State::AwaitingDisconnectAck { remote },
                Opcode::DisconnectRequest,
            ) => {
                Self::send_disconnect_ack(&mut effects, remote);
                self.end(&mut effects);
            }
            (State::AwaitingAck { .. }, Opcode::DisconnectRequest) => {
                effects.send(reset(self.local), Bytes::new());
                self.end(&mut effects);
            }
            (
                State::Connected { .. } | State::AwaitingDisconnectAck { .. },
                Opcode::DisconnectAck,
            ) => self.end(&mut effects),
            _ => {}
        }
        effects
    }

    /// Our connect request taken: connected at the smaller of the
    /// windows, and what the session wrote meanwhile sent.
    fn on_connect_ack(
        &mut self,
        now: Instant,
        effects: &mut Effects,
        header: &TransportHeader,
        info: &Bytes,
    ) {
        self.stop_t1(effects);
        self.retries = 0;
        let window = ConnectAckInfo::parse(info)
            .ok()
            .and_then(|ack| Window::new(ack.window))
            .map_or(self.params.window, |w| w.min(self.params.window));
        self.window = window;
        self.unacked = sending(window);
        self.reseq = receiving(window);
        let remote = acknowledging(header);
        self.state = State::Connected { remote };
        effects.tell(Indication::Connected { window });
        self.stir(effects);
        self.pump(now, effects, remote);
    }

    /// A connect acknowledgment with choke: our request refused, or,
    /// once the circuit is made, the circuit ended.
    fn refused(&mut self, effects: &mut Effects) {
        if let State::AwaitingAck { .. } = self.state {
            self.close(effects, Closed::Refused);
        } else {
            self.end(effects);
        }
    }

    /// T1 ran out: send again with more patience, or give up.
    pub fn t1_expired(&mut self, now: Instant) -> Effects {
        let mut effects = Effects::default();
        self.t1_running = false;
        match self.state {
            State::AwaitingAck { request, .. } => {
                if self.given_up() {
                    self.close(&mut effects, Closed::Timeout);
                    return effects;
                }
                self.send_request(&mut effects, &request);
                self.start_t1(&mut effects);
            }
            State::AwaitingDisconnectAck { remote } => {
                if self.given_up() {
                    self.close(&mut effects, Closed::Timeout);
                    return effects;
                }
                Self::send_disconnect_request(&mut effects, remote);
                self.start_t1(&mut effects);
            }
            State::Connected { remote, .. } => {
                // A choke that was never withdrawn is not waited on
                // for ever.
                self.peer_choked &= self.params.busy.is_some();
                if self.given_up() {
                    Self::send_disconnect_request(&mut effects, remote);
                    self.close(&mut effects, Closed::Timeout);
                    return effects;
                }
                self.measuring = None;
                let again: Vec<(Seq<Mod256>, Held)> =
                    self.unacked.held().map(|(seq, sent)| (seq, sent.held.clone())).collect();
                for (seq, held) in again {
                    self.sent_again += 1;
                    self.send_information(&mut effects, remote, seq, &held);
                }
                self.pump(now, &mut effects, remote);
                if !self.unacked.is_empty() {
                    self.start_t1(&mut effects);
                }
            }
            State::AwaitingAccept { .. } | State::Closed => {}
        }
        effects
    }

    pub fn busy_expired(&mut self, now: Instant) -> Effects {
        let mut effects = Effects::default();
        if let State::Connected { remote } = self.state {
            self.peer_choked = false;
            self.pump(now, &mut effects, remote);
        }
        effects
    }

    pub fn idle_expired(&mut self) -> Effects {
        if self.goodbye || !matches!(self.state, State::Connected { .. }) {
            return Effects::default();
        }
        self.ends_as = Closed::Idle;
        self.disconnect()
    }

    fn stir(&self, effects: &mut Effects) {
        if let Some(idle) = self.params.idle {
            effects.timers.idle = Some(TimerChange::Start(idle));
        }
    }

    /// T2 ran out: the acknowledgment goes on its own.
    pub fn t2_expired(&mut self) -> Effects {
        let mut effects = Effects::default();
        self.t2_running = false;
        if let State::Connected { remote, .. } = self.state {
            self.send_ack(&mut effects, remote, false);
        }
        effects
    }

    // --- sending ---

    /// Pieces the session wrote that the far end has not taken: those
    /// still waiting for the window, and those in it that the far end
    /// has not acknowledged.
    ///
    /// A disconnect request would leave both behind, so a session's
    /// disconnect waits for this to reach zero.  T1 and N2 bound the
    /// wait: a far end that never acknowledges closes the circuit as
    /// a timeout instead.
    fn owed_to_the_far_end(&self) -> usize {
        self.unsent() + usize::from(self.outstanding())
    }

    /// Ask the far end to bring the circuit down.
    fn ask_to_disconnect(&mut self, effects: &mut Effects, remote: CircuitId) {
        self.state = State::AwaitingDisconnectAck { remote };
        self.retries = 0;
        self.stop_t2(effects);
        Self::send_disconnect_request(effects, remote);
        self.start_t1(effects);
    }

    /// Send what the window and the far end's choke allow.
    fn pump(&mut self, now: Instant, effects: &mut Effects, remote: CircuitId) {
        self.send_while_able(now, effects, remote, Self::next_piece);
        // The last acknowledgment the session's goodbye was waiting on.
        if self.goodbye
            && matches!(self.state, State::Connected { .. })
            && self.owed_to_the_far_end() == 0
        {
            self.ask_to_disconnect(effects, remote);
        }
    }

    fn send_while_able(
        &mut self,
        now: Instant,
        effects: &mut Effects,
        remote: CircuitId,
        next: impl Fn(&mut Self) -> Option<Sent>,
    ) {
        let was_idle = self.unacked.is_empty();
        while self.can_send()
            && let Some(sent) = next(self)
            && let Ok(seq) = self.unacked.send(sent.clone())
        {
            if self.measuring.is_none() {
                self.measuring = Some((seq, now));
            }
            self.send_information(effects, remote, seq, &sent.held);
        }
        self.time_sending(effects, was_idle);
    }

    fn can_send(&self) -> bool {
        !self.peer_choked && !self.unacked.is_full()
    }

    fn link_for_stream(&self) -> stream::Link {
        if matches!(self.state, State::Connected { .. }) && self.can_send() {
            stream::Link::Open
        } else {
            stream::Link::Closed
        }
    }

    fn next_frame(&mut self, now: Instant) -> Option<Sent> {
        let (size, link) = (self.stream_paclen(), self.link_for_stream());
        match &mut self.outbox {
            Outbox::Packets(_) => None,
            Outbox::Stream(stream) => stream.cut(now, size, link).map(Sent::from),
        }
    }

    fn next_piece(&mut self) -> Option<Sent> {
        let Outbox::Packets(waiting) = &mut self.outbox else {
            return None;
        };
        let message = waiting.front_mut()?;
        let data = message.next_piece(message.longest_piece(self.carried));
        let more_follows = !message.is_empty();
        if !more_follows {
            waiting.pop_front();
        }
        Some(Held { more_follows, data }.into())
    }

    /// T1 after sending: started afresh when a window that was idle
    /// has frames out again, and running while the far end's choke
    /// holds pieces back with nothing out.  In that case T1 is still
    /// what stops waiting on a choke whose withdrawal was lost, as
    /// LinBPQ runs its session timer while choked with data queued.
    fn time_sending(&mut self, effects: &mut Effects, was_idle: bool) {
        let choked_with_a_queue =
            self.params.busy.is_none() && self.peer_choked && self.unsent() > 0;
        if (was_idle && !self.unacked.is_empty()) || (choked_with_a_queue && !self.t1_running) {
            self.start_t1(effects);
        }
    }

    fn send_information(
        &mut self,
        effects: &mut Effects,
        remote: CircuitId,
        seq: Seq<Mod256>,
        held: &Held,
    ) {
        let header = TransportHeader::new(
            remote.index,
            remote.id,
            seq.value(),
            self.reseq.vr().value(),
            Opcode::Information,
        )
        .with_flags(held.more_follows, false, self.choked);
        self.acked(effects);
        effects.send(header, held.data.clone());
    }

    fn send_ack(&mut self, effects: &mut Effects, remote: CircuitId, nak: bool) {
        let header = TransportHeader::new(
            remote.index,
            remote.id,
            self.unacked.vs().value(),
            self.reseq.vr().value(),
            Opcode::InformationAck,
        )
        .with_flags(false, nak, self.choked);
        self.acked(effects);
        effects.send(header, Bytes::new());
    }

    /// V(R) has gone out: nothing is pending for T2.
    fn acked(&mut self, effects: &mut Effects) {
        self.last_acked = self.reseq.vr();
        self.stop_t2(effects);
    }

    fn send_request(&mut self, effects: &mut Effects, request: &ConnectRequestInfo) {
        let header =
            TransportHeader::new(self.local.index, self.local.id, 0, 0, Opcode::ConnectRequest);
        effects.send(header, Bytes::copy_from_slice(&request.encode()));
    }

    fn send_ack_of_request(&mut self, effects: &mut Effects, remote: CircuitId) {
        let header = TransportHeader::new(
            remote.index,
            remote.id,
            self.local.index,
            self.local.id,
            Opcode::ConnectAck,
        );
        let info = ConnectAckInfo { window: self.window.get() };
        effects.send(header, Bytes::copy_from_slice(&info.encode()));
    }

    fn send_disconnect_request(effects: &mut Effects, remote: CircuitId) {
        let header = TransportHeader::new(remote.index, remote.id, 0, 0, Opcode::DisconnectRequest);
        effects.send(header, Bytes::new());
    }

    fn send_disconnect_ack(effects: &mut Effects, remote: CircuitId) {
        let header = TransportHeader::new(remote.index, remote.id, 0, 0, Opcode::DisconnectAck);
        effects.send(header, Bytes::new());
    }

    // --- receiving ---

    /// The far end's V(R), NAK and choke.
    fn on_ack(
        &mut self,
        now: Instant,
        effects: &mut Effects,
        remote: CircuitId,
        nr: u8,
        nak: bool,
        choke: bool,
    ) {
        self.may_ask_again = None;
        let va = self.unacked.va();
        let messages = self.messages_unacknowledged();
        let Ok(count) = self.unacked.acknowledge(crate::seq::wire(nr)) else {
            // Not an acknowledgment of anything we sent.
            return;
        };
        self.messages_acknowledged += messages - self.messages_unacknowledged();
        if count > 0 {
            self.acknowledged(now, effects, va, count);
        }
        if let Some(busy) = self.params.busy {
            effects.timers.busy = match (self.peer_choked, choke) {
                (true, true) if self.goodbye => None,
                (_, true) => Some(TimerChange::Start(busy)),
                (true, false) => Some(TimerChange::Stop),
                (false, false) => None,
            };
        }
        self.peer_choked = choke;
        if nak {
            self.resend_oldest(effects, remote);
        }
        self.pump(now, effects, remote);
    }

    fn messages_unacknowledged(&self) -> u64 {
        self.unacked.held().map(|(_, sent)| sent.messages as u64).sum()
    }

    fn acknowledged(&mut self, now: Instant, effects: &mut Effects, va: Seq<Mod256>, count: u8) {
        if let Some((seq, since)) = self.measuring
            && seq.distance_from(va) < count
        {
            self.rtt.update(now.duration_since(since));
            self.backoff = 0;
            self.measuring = None;
        }
        self.retries = 0;
        self.naks = 0;
        if self.unacked.is_empty() {
            self.stop_t1(effects);
        } else {
            self.start_t1(effects);
        }
    }

    fn resend_oldest(&mut self, effects: &mut Effects, remote: CircuitId) {
        if self.naks < self.params.n2
            && let Some((seq, first)) =
                self.unacked.oldest().map(|(seq, sent)| (seq, sent.held.clone()))
        {
            // The far end has a gap: the oldest unacknowledged frame
            // again, and its round trip no longer counts.  At most N2
            // times in a row with nothing acknowledged since: a far
            // end that answers every resend with another NAK would
            // otherwise have the circuit resend as fast as the link
            // takes it, uncounted, and past that it waits for T1 (the
            // class of linux-netdev/mod-orphan PR 8).
            self.naks += 1;
            self.measuring = None;
            self.sent_again += 1;
            self.send_information(effects, remote, seq, &first);
        }
    }

    /// A frame's information at this sequence number.
    fn on_data(
        &mut self,
        effects: &mut Effects,
        remote: CircuitId,
        seq: u8,
        more_follows: bool,
        data: Bytes,
    ) {
        let seq = crate::seq::wire(seq);
        let expected = self.reseq.vr();
        let read = self.reseq.read();
        let held = seq.distance_from(read) < expected.distance_from(read);
        if held || !self.reseq.in_window(seq) {
            // Behind us: our acknowledgment was lost.
            self.send_ack(effects, remote, false);
            return;
        }
        // At V(R) or ahead of it: kept, a copy already held staying.
        self.reseq.insert(seq, Held { more_follows, data });
        self.stir(effects);
        self.take_received(effects);
        if self.reseq.vr() == expected {
            // Ahead of us: the far end told what we need.
            self.nak_once(effects, remote);
            return;
        }
        self.nak_sent = false;
        if self.reseq.vr().distance_from(self.last_acked) >= self.window.get() {
            self.send_ack(effects, remote, false);
        } else if !self.t2_running {
            self.t2_running = true;
            effects.timers.t2 = Some(TimerChange::Start(self.params.ack_delay));
        }
    }

    fn take_received(&mut self, effects: &mut Effects) {
        while self.taken_while_choked < TAKEN_WHILE_CHOKED
            && let Some(Held { more_follows, data }) = self.reseq.take_next()
        {
            self.taken_while_choked += u8::from(self.choked);
            effects.tell(Indication::Data { data, more_follows });
        }
    }

    fn nak_once(&mut self, effects: &mut Effects, remote: CircuitId) {
        if !self.nak_sent {
            self.nak_sent = true;
            self.send_ack(effects, remote, true);
        }
    }

    // --- timers and closing ---

    /// T1: the round trip's, or until one is measured the far end's T1
    /// where it said one, never under the floor, doubled for each
    /// expiry since a round trip was last measured, up to 2^4, and
    /// never over the cap.
    fn rto(&self) -> Duration {
        let least = self.params.min_rto;
        let measured = self.rtt.rto().or(self.far_t1).map_or(least, |t1| t1.max(least));
        let doubled = measured * (1u32 << self.backoff.min(4));
        doubled.min(self.params.max_rto)
    }

    /// T1 has run out again: one more expiry against N2 and in the
    /// backoff.  Whether N2 is spent.
    fn given_up(&mut self) -> bool {
        self.retries += 1;
        self.backoff = self.backoff.saturating_add(1);
        self.retries > self.params.n2
    }

    fn start_t1(&mut self, effects: &mut Effects) {
        self.t1_running = true;
        effects.timers.t1 = Some(TimerChange::Start(self.rto()));
    }

    fn stop_t1(&mut self, effects: &mut Effects) {
        if self.t1_running {
            self.t1_running = false;
            effects.timers.t1 = Some(TimerChange::Stop);
        }
    }

    fn stop_t2(&mut self, effects: &mut Effects) {
        if self.t2_running {
            self.t2_running = false;
            // Started and stopped in one transition is no change.
            effects.timers.t2 = match effects.timers.t2 {
                Some(TimerChange::Start(_)) => None,
                _ => Some(TimerChange::Stop),
            };
        }
    }

    fn close(&mut self, effects: &mut Effects, why: Closed) {
        self.state = State::Closed;
        self.stop_t1(effects);
        self.stop_t2(effects);
        effects.timers.busy = self.params.busy.map(|_| TimerChange::Stop);
        effects.timers.idle = self.params.idle.map(|_| TimerChange::Stop);
        self.outbox.clear();
        self.unacked.restart();
        self.taken_while_choked = 0;
        self.take_received(effects);
        self.reseq = receiving(self.window);
        effects.tell(Indication::Closed(why));
    }
}

// ---------------------------------------------------------------------------
// Demultiplexing
// ---------------------------------------------------------------------------

/// The reset that tells a far end it has named `pair`, which is no
/// circuit here: the pair in the index and id bytes and, as LinBPQ has
/// it, in the sequence bytes, TX the index and RX the id.
fn reset(pair: CircuitId) -> TransportHeader {
    TransportHeader::new(pair.index, pair.id, pair.index, pair.id, Opcode::Reset)
}

fn acknowledging(header: &TransportHeader) -> CircuitId {
    CircuitId::new(header.tx_seq(), header.rx_seq())
}

fn stray(named: CircuitId, header: &TransportHeader) -> Option<TransportHeader> {
    match header.opcode() {
        Opcode::ConnectAck if !header.is_connection_refused() => {
            let far = acknowledging(header);
            Some(TransportHeader::new(far.index, far.id, 0, 0, Opcode::DisconnectRequest))
        }
        Opcode::DisconnectAck => None,
        _ => Some(reset(named)),
    }
}

fn refusal(pair: CircuitId) -> TransportHeader {
    TransportHeader::new(pair.index, pair.id, 0, 0, Opcode::ConnectAck)
        .with_flags(false, false, true)
}

/// A node's circuits, by our name for each.
#[derive(Debug, Clone, Default)]
pub struct Circuits {
    names: Allocator,
    circuits: BTreeMap<CircuitId, Circuit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub circuit: CircuitId,
    pub local_node: station::Id,
    pub effects: Effects,
}

/// A frame's circuit, found or made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Demuxed {
    /// A new circuit, a node's request for it: `accept` or `refuse`
    /// answers.
    Asked(CircuitId, Asked),
    AskedAnew {
        ended: Ended,
        circuit: CircuitId,
        asked: Asked,
    },
    /// The circuit named, and what the frame did.
    On {
        circuit: CircuitId,
        local_node: station::Id,
        effects: Effects,
    },
    Unknown {
        /// The circuit the frame named.
        named: CircuitId,
        /// What goes back to the far end.
        answer: Option<TransportHeader>,
    },
}

impl Circuits {
    /// Open a circuit to `node` for `user`; see [`Circuit::connect`].
    pub fn connect(
        &mut self,
        node: station::Id,
        user: station::Id,
        origin: station::Id,
        params: Params,
    ) -> Result<(CircuitId, Effects), Full> {
        let Some(vacant) = self.vacant() else {
            return Err(Full);
        };
        let local = *vacant.key();
        let (circuit, effects) = Circuit::connect(local, node, user, origin, params);
        vacant.insert(circuit);
        Ok((local, effects))
    }

    fn vacant(&mut self) -> Option<VacantEntry<'_, CircuitId, Circuit>> {
        let name = self.names.candidates().find(|name| !self.circuits.contains_key(name))?;
        match self.circuits.entry(name) {
            Entry::Vacant(vacant) => Some(vacant),
            Entry::Occupied(_) => None,
        }
    }

    /// A frame from `origin`: to the circuit it names, or to a new one
    /// for a connect request.  A connect request sent again finds the
    /// circuit it made.  A frame whose circuit closed removes it.
    pub fn on_frame(
        &mut self,
        now: Instant,
        origin: station::Id,
        dialled: station::Id,
        header: &TransportHeader,
        info: Bytes,
        params: &Params,
    ) -> Demuxed {
        let named = CircuitId::new(header.circuit_index(), header.circuit_id());
        let local = match header.opcode() {
            Opcode::Reset => return self.on_reset(origin, named, header),
            Opcode::ConnectRequest => {
                match self.requested(origin, dialled, named, header, &info, params) {
                    ControlFlow::Continue(local) => local,
                    ControlFlow::Break(demuxed) => return demuxed,
                }
            }
            _ => named,
        };
        self.drive_from(origin, header, local, |c| c.on_frame(now, header, info))
            .unwrap_or_else(|| Demuxed::Unknown { named, answer: stray(named, header) })
    }

    /// A connect request: the circuit it asked for before, if this is
    /// it again, to take it as any frame is; otherwise a new circuit,
    /// answered, or none if the request does not parse.
    fn requested(
        &mut self,
        origin: station::Id,
        dialled: station::Id,
        named: CircuitId,
        header: &TransportHeader,
        info: &Bytes,
        params: &Params,
    ) -> ControlFlow<Demuxed, CircuitId> {
        let Ok(request) = ConnectRequestInfo::parse(info) else {
            return ControlFlow::Break(Demuxed::Unknown { named, answer: None });
        };
        let held = self
            .circuits
            .values()
            .find(|c| c.far.knows(origin) && c.remote() == Some(named) && !c.is_closed());
        let ended = match held {
            Some(repeated) if repeated.is_asked_again(dialled, request.user) => {
                return ControlFlow::Continue(repeated.local());
            }
            Some(forgotten) => {
                let (circuit, local_node) = (forgotten.local(), forgotten.local_node());
                self.drive(circuit, Circuit::on_reset).map(|effects| Ended {
                    circuit,
                    local_node,
                    effects,
                })
            }
            None => None,
        };
        let Some(vacant) = self.vacant() else {
            return ControlFlow::Break(Demuxed::Unknown { named, answer: Some(refusal(named)) });
        };
        let local = *vacant.key();
        let (circuit, asked) =
            Circuit::answer(local, origin, dialled, header, &request, params.clone());
        vacant.insert(circuit);
        ControlFlow::Break(match ended {
            Some(ended) => Demuxed::AskedAnew { ended, circuit: local, asked },
            None => Demuxed::Asked(local, asked),
        })
    }

    /// A reset from `origin`: it has no circuit by the pair the reset
    /// names, so ours to it by that pair is over.  LinBPQ puts the pair
    /// in the sequence bytes, TX the index and RX the id, and leaves it
    /// in the index and id bytes too; either finds the circuit.  See
    /// [`Circuit::named_by_reset`] for the pair a reset names.
    fn on_reset(
        &mut self,
        origin: station::Id,
        named: CircuitId,
        header: &TransportHeader,
    ) -> Demuxed {
        let pair = CircuitId::new(header.tx_seq(), header.rx_seq());
        let local = self
            .circuits
            .values()
            .find(|c| c.far.knows(origin) && (c.named_by_reset(named) || c.named_by_reset(pair)))
            .map(Circuit::local);
        local
            .and_then(|local| self.driven(local, Circuit::on_reset))
            .unwrap_or(Demuxed::Unknown { named, answer: None })
    }

    fn drive_from(
        &mut self,
        origin: station::Id,
        header: &TransportHeader,
        local: CircuitId,
        act: impl FnOnce(&mut Circuit) -> Effects,
    ) -> Option<Demuxed> {
        let circuit = self.circuits.get_mut(&local)?;
        if circuit.acknowledged_by_another(header) || !circuit.far.hears(origin, header.opcode()) {
            return None;
        }
        self.driven(local, act)
    }

    fn driven(
        &mut self,
        circuit: CircuitId,
        act: impl FnOnce(&mut Circuit) -> Effects,
    ) -> Option<Demuxed> {
        let local_node = self.circuits.get(&circuit)?.local_node;
        let effects = self.drive(circuit, act)?;
        Some(Demuxed::On { circuit, local_node, effects })
    }

    /// Do something with a circuit, and forget it if that closed it.
    pub fn drive(
        &mut self,
        local: CircuitId,
        act: impl FnOnce(&mut Circuit) -> Effects,
    ) -> Option<Effects> {
        let circuit = self.circuits.get_mut(&local)?;
        let effects = act(circuit);
        if circuit.is_closed() {
            self.circuits.remove(&local);
        }
        Some(effects)
    }

    pub fn fit(&mut self, local: CircuitId, carried: NonZeroUsize) {
        if let Some(circuit) = self.circuits.get_mut(&local) {
            circuit.fit(carried);
        }
    }

    pub fn fit_stream(&mut self, local: CircuitId, carried: NonZeroUsize) {
        if let Some(circuit) = self.circuits.get_mut(&local) {
            circuit.fit_stream(carried);
        }
    }

    pub fn send_as_stream(&mut self, local: CircuitId, hold_limit: Duration) {
        if let Some(circuit) = self.circuits.get_mut(&local) {
            circuit.send_as_stream(hold_limit);
        }
    }

    pub fn set_hold_limit(&mut self, local: CircuitId, hold_limit: Duration) {
        if let Some(circuit) = self.circuits.get_mut(&local) {
            circuit.set_hold_limit(hold_limit);
        }
    }

    pub fn forget(&mut self, local: CircuitId) {
        self.circuits.remove(&local);
    }

    /// The circuit this end calls `local`.
    pub fn get(&self, local: CircuitId) -> Option<&Circuit> {
        self.circuits.get(&local)
    }

    /// Every circuit.
    pub fn iter(&self) -> impl Iterator<Item = &Circuit> {
        self.circuits.values()
    }

    /// How many circuits there are.
    pub fn len(&self) -> usize {
        self.circuits.len()
    }

    /// Whether there are no circuits.
    pub fn is_empty(&self) -> bool {
        self.circuits.is_empty()
    }
}

#[cfg(test)]
mod tests;
