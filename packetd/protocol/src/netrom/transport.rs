// SPDX-License-Identifier: MIT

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
//! with a NAK, which asks for the first unacknowledged frame only
//! (a lost NAK is T1's to recover from); a frame
//! outside the window is an old duplicate, answered with an
//! acknowledgment so a peer whose acknowledgment was lost moves on.
//! Acknowledgments ride on information frames when there is one to
//! send, and otherwise wait T2 (so several frames share one) unless
//! the receive window is full.  Choke says stop: a peer's choke holds
//! our sends until it clears it or T1 gives up waiting, and our own
//! choke, set when the consumer has no room, goes out at once and is
//! withdrawn the same way.
//!
//! T1 is the retransmission timer, from a Jacobson/Karels estimate of
//! the round trip; each expiry doubles it up to 2^4 and 600 s, sends
//! everything unacknowledged again, and after N2 expiries the circuit
//! is closed with a disconnect request as courtesy.  A retransmitted
//! frame's round trip is not measured (Karn).
//!
//! The machine is sans-IO: it is told the time and returns
//! [`Effects`]: frames for the network layer, at most one change per
//! timer, and indications for the session.  The circuit is gone
//! exactly when a [`Indication::Closed`] has been given.
//! [`Circuits`] finds a frame's circuit by our index and id, and a
//! connect request's by the origin node and the requester's pair, so
//! a request sent again gets its acknowledgment again.
//!
//! Model: docs/formal/netrom_circuit.tla.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::num::{NonZeroU8, NonZeroUsize};
use std::time::{Duration, Instant};

use bytes::Bytes;

use super::header::{ConnectAckInfo, ConnectRequestInfo, Opcode, TransportHeader};
use crate::ax25::timer::JacobsonKarels;
use crate::seq::{Mod256, Seq, Unacknowledged};
use crate::station;
use crate::timers::TimerChange;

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

/// Names circuits, each unlike the last: the index goes round, the id
/// goes round skipping zero, which on the wire means no circuit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Allocator {
    next_index: u8,
    next_id: u8,
}

impl Default for Allocator {
    fn default() -> Self {
        Self {
            next_index: 1,
            next_id: 1,
        }
    }
}

impl Allocator {
    /// The next name.
    pub fn allocate(&mut self) -> CircuitId {
        let named = CircuitId::new(self.next_index, self.next_id);
        self.next_index = self.next_index.wrapping_add(1);
        self.next_id = match self.next_id.wrapping_add(1) {
            0 => 1,
            id => id,
        };
        named
    }
}

/// A window: 1 to 127 frames unacknowledged at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Window(NonZeroU8);

impl Window {
    /// The most the protocol allows.
    pub const MAX: Self = Self(NonZeroU8::new(127).unwrap());

    /// A window of `frames`, if that is 1 to 127.
    pub const fn new(frames: u8) -> Option<Self> {
        if frames == 0 || frames > 127 {
            return None;
        }
        match NonZeroU8::new(frames) {
            Some(w) => Some(Self(w)),
            None => None,
        }
    }

    /// The window as a number of frames.
    pub const fn get(self) -> u8 {
        self.0.get()
    }
}

impl From<Window> for NonZeroU8 {
    fn from(window: Window) -> Self {
        window.0
    }
}

impl fmt::Display for Window {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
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
    /// The round trip to start from, when the node knows one.
    pub srtt: Option<Duration>,
    /// The least T1 is, whatever the round trip measured.
    pub min_rto: Duration,
    /// The most T1 backs off to.
    pub max_rto: Duration,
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
}

/// Why a circuit is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// The far end refused the connect request.
    Refused,
    /// The far end asked.
    Peer,
    /// We asked, and it is done.
    Local,
    /// N2 expiries of T1 with no answer.
    Timeout,
}

impl fmt::Display for Closed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Refused => "refused",
            Self::Peer => "disconnected by the far end",
            Self::Local => "disconnected",
            Self::Timeout => "no answer",
        })
    }
}

/// What the session is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indication {
    /// A node's user asks for a circuit; `accept` or `refuse` answers.
    ConnectRequest {
        /// The node asking.
        node: station::Id,
        /// The user asking.
        user: station::Id,
        /// The window proposed.
        window: Window,
    },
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

/// Where the circuit is, and what only that place knows: the far
/// end's name for the circuit once it has said, and our request
/// while it is the thing being sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Our connect request is out, to send again on T1.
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
        /// Set when the session has said it is done and the far end
        /// has not yet taken everything the session wrote.  The
        /// disconnect request waits for it, since the far end would
        /// never see what it had not acknowledged.
        goodbye: bool,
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

/// One end of a NET/ROM circuit.
///
/// The four booleans are the model's variables (peer_choked, choked,
/// t1_running, t2_running in netrom_circuit.tla), each set and
/// cleared by its own event; none is a state of another, so they are
/// not an enum.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct Circuit {
    local: CircuitId,
    /// The node at the far end.
    remote_node: station::Id,
    state: State,
    params: Params,
    /// The window in force once connected.
    window: Window,

    // Sending.
    /// What is out: V(A) to V(S) and the frames between them.
    unacked: Unacknowledged<Mod256, Held>,
    /// Pieces the window has not taken yet.
    outbox: VecDeque<(bool, Bytes)>,
    peer_choked: bool,
    /// The frame whose round trip is being measured, and since when.
    measuring: Option<(Seq<Mod256>, Instant)>,
    rtt: JacobsonKarels,
    retries: u8,
    /// NAK-driven resends in a row with nothing acknowledged since,
    /// bounded by N2 as T1 expiries are.
    naks: u8,
    t1_running: bool,

    // Receiving.
    vr: Seq<Mod256>,
    /// V(R) as last told to the far end.
    last_acked: Seq<Mod256>,
    /// Frames ahead of V(R), by sequence number, until the gap before
    /// them fills.
    reseq: HashMap<Seq<Mod256>, Held>,
    choked: bool,
    t2_running: bool,
}

/// An empty send window `window` wide.
fn sending(window: Window) -> Unacknowledged<Mod256, Held> {
    Unacknowledged::new(Mod256, window.into()).expect("a window is one to 127")
}

impl Circuit {
    fn new(local: CircuitId, remote_node: station::Id, state: State, params: Params) -> Self {
        let rtt = JacobsonKarels::new(params.srtt, params.max_rto);
        let unacked = sending(params.window);
        Self {
            local,
            remote_node,
            state,
            window: params.window,
            params,
            unacked,
            outbox: VecDeque::new(),
            peer_choked: false,
            measuring: None,
            rtt,
            retries: 0,
            naks: 0,
            t1_running: false,
            vr: Seq::zero(Mod256),
            last_acked: Seq::zero(Mod256),
            reseq: HashMap::new(),
            choked: false,
            t2_running: false,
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
        };
        let mut circuit = Self::new(local, node, State::AwaitingAck { request }, params);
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
        header: &TransportHeader,
        request: &ConnectRequestInfo,
        params: Params,
    ) -> (Self, Effects) {
        let proposed = Window::new(request.window)
            .map_or(params.window, |proposed| proposed.min(params.window));
        let remote = CircuitId::new(header.circuit_index(), header.circuit_id());
        let circuit = Self::new(
            local,
            node,
            State::AwaitingAccept { remote, proposed },
            params,
        );
        let mut effects = Effects::default();
        effects.tell(Indication::ConnectRequest {
            node: request.node,
            user: request.user,
            window: proposed,
        });
        (circuit, effects)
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

    /// The node at the far end.
    pub fn remote_node(&self) -> station::Id {
        self.remote_node
    }

    #[cfg(test)]
    fn is_connected(&self) -> bool {
        matches!(self.state, State::Connected { .. })
    }

    /// Gone: a `Closed` indication was given.
    pub fn is_closed(&self) -> bool {
        self.state == State::Closed
    }

    #[cfg(test)]
    fn window(&self) -> Window {
        self.window
    }

    /// Pieces waiting for the window.
    pub fn queued(&self) -> usize {
        self.outbox.len()
    }

    /// Frames sent and not acknowledged.
    pub fn outstanding(&self) -> u8 {
        self.unacked.outstanding()
    }

    /// The far end said stop.
    #[cfg(test)]
    fn peer_choked(&self) -> bool {
        self.peer_choked
    }

    /// We said stop.
    #[cfg(test)]
    fn choked(&self) -> bool {
        self.choked
    }

    // --- what the session does ---

    /// Take the far end's request, at the smaller of the windows.
    pub fn accept(&mut self) -> Effects {
        let mut effects = Effects::default();
        let State::AwaitingAccept { remote, proposed } = self.state else {
            return effects;
        };
        self.window = proposed;
        self.unacked = sending(proposed);
        self.state = State::Connected {
            remote,
            goodbye: false,
        };
        self.send_ack_of_request(&mut effects, remote);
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
    /// allows, the rest queued.
    pub fn send(&mut self, now: Instant, data: Bytes) -> Effects {
        let mut effects = Effects::default();
        // Nothing after the session's goodbye: that was the last
        // thing it had to say.
        let State::Connected {
            remote,
            goodbye: false,
        } = self.state
        else {
            return effects;
        };
        if data.is_empty() {
            return effects;
        }
        let paclen = self.params.paclen.get();
        let mut rest = data;
        while rest.len() > paclen {
            let piece = rest.split_to(paclen);
            self.outbox.push_back((true, piece));
        }
        self.outbox.push_back((false, rest));
        self.pump(now, &mut effects, remote);
        effects
    }

    /// Whether the consumer has room: no room is our choke, told to
    /// the far end at once, and room again withdraws it the same way.
    pub fn room(&mut self, has_room: bool) -> Effects {
        let mut effects = Effects::default();
        if self.choked == !has_room {
            return effects;
        }
        self.choked = !has_room;
        if let State::Connected { remote, .. } = self.state {
            self.send_ack(&mut effects, remote, false);
        }
        effects
    }

    /// Bring the circuit down.
    pub fn disconnect(&mut self) -> Effects {
        let mut effects = Effects::default();
        match self.state {
            State::Connected { remote, .. } if self.owed_to_the_far_end() > 0 => {
                self.state = State::Connected {
                    remote,
                    goodbye: true,
                };
            }
            State::Connected { remote, .. } => self.ask_to_disconnect(&mut effects, remote),
            State::AwaitingAck { .. } => self.close(&mut effects, Closed::Local),
            State::AwaitingAccept { .. } => return self.refuse(),
            State::AwaitingDisconnectAck { .. } | State::Closed => {}
        }
        effects
    }

    // --- what the far end does ---

    /// A frame for this circuit.
    pub fn on_frame(&mut self, now: Instant, header: &TransportHeader, info: Bytes) -> Effects {
        let mut effects = Effects::default();
        match (self.state, header.opcode()) {
            (State::AwaitingAck { .. }, Opcode::ConnectAck) => {
                self.stop_t1(&mut effects);
                if header.is_connection_refused() {
                    self.close(&mut effects, Closed::Refused);
                    return effects;
                }
                let window = ConnectAckInfo::parse(&info)
                    .ok()
                    .and_then(|ack| Window::new(ack.window))
                    .map_or(self.params.window, |w| w.min(self.params.window));
                self.window = window;
                self.unacked = sending(window);
                self.state = State::Connected {
                    remote: CircuitId::new(header.tx_seq(), header.rx_seq()),
                    goodbye: false,
                };
                effects.tell(Indication::Connected { window });
            }
            (State::Connected { remote, .. }, Opcode::ConnectRequest) => {
                // Our acknowledgment was lost: the same answer again.
                self.send_ack_of_request(&mut effects, remote);
            }
            (State::Connected { remote, .. }, Opcode::Information) => {
                // Its data first, so what its acknowledgment makes us
                // send acknowledges it in turn.
                self.on_data(
                    &mut effects,
                    remote,
                    header.tx_seq(),
                    header.more_follows(),
                    info,
                );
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
                State::Connected { remote, .. } | State::AwaitingAccept { remote, .. },
                Opcode::DisconnectRequest,
            ) => {
                Self::send_disconnect_ack(&mut effects, remote);
                self.close(&mut effects, Closed::Peer);
            }
            (State::AwaitingDisconnectAck { remote }, Opcode::DisconnectRequest) => {
                Self::send_disconnect_ack(&mut effects, remote);
                self.close(&mut effects, Closed::Local);
            }
            (State::AwaitingDisconnectAck { .. }, Opcode::DisconnectAck) => {
                self.close(&mut effects, Closed::Local);
            }
            _ => {}
        }
        effects
    }

    /// T1 ran out: send again with more patience, or give up.
    pub fn t1_expired(&mut self, now: Instant) -> Effects {
        let mut effects = Effects::default();
        self.t1_running = false;
        match self.state {
            State::AwaitingAck { request } => {
                self.retries += 1;
                if self.retries > self.params.n2 {
                    self.close(&mut effects, Closed::Timeout);
                    return effects;
                }
                self.send_request(&mut effects, &request);
                self.start_t1(&mut effects);
            }
            State::AwaitingDisconnectAck { remote } => {
                self.retries += 1;
                if self.retries > self.params.n2 {
                    self.close(&mut effects, Closed::Timeout);
                    return effects;
                }
                Self::send_disconnect_request(&mut effects, remote);
                self.start_t1(&mut effects);
            }
            State::Connected { remote, .. } => {
                self.retries += 1;
                // A choke that was never withdrawn is not waited on
                // for ever.
                self.peer_choked = false;
                if self.retries > self.params.n2 {
                    Self::send_disconnect_request(&mut effects, remote);
                    self.close(&mut effects, Closed::Timeout);
                    return effects;
                }
                self.measuring = None;
                let again: Vec<(Seq<Mod256>, Held)> = self
                    .unacked
                    .held()
                    .map(|(seq, held)| (seq, held.clone()))
                    .collect();
                for (seq, held) in again {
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
        self.outbox.len() + usize::from(self.outstanding())
    }

    /// Ask the far end to bring the circuit down.
    fn ask_to_disconnect(&mut self, effects: &mut Effects, remote: CircuitId) {
        self.state = State::AwaitingDisconnectAck { remote };
        self.retries = 0;
        self.stop_t2(effects);
        Self::send_disconnect_request(effects, remote);
        self.restart_t1(effects, self.rto());
    }

    /// Send what the window and the far end's choke allow.
    fn pump(&mut self, now: Instant, effects: &mut Effects, remote: CircuitId) {
        let was_idle = self.unacked.is_empty();
        while !self.peer_choked
            && let Some((more_follows, data)) = self.outbox.pop_front()
        {
            let held = Held { more_follows, data };
            let seq = match self.unacked.send(held.clone()) {
                Ok(seq) => seq,
                Err(held) => {
                    self.outbox.push_front((held.more_follows, held.data));
                    break;
                }
            };
            if self.measuring.is_none() {
                self.measuring = Some((seq, now));
            }
            self.send_information(effects, remote, seq, &held);
        }
        if was_idle && !self.unacked.is_empty() {
            self.restart_t1(effects, self.rto());
        }
        // The last acknowledgment the session's goodbye was waiting on.
        if matches!(self.state, State::Connected { goodbye: true, .. })
            && self.owed_to_the_far_end() == 0
        {
            self.ask_to_disconnect(effects, remote);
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
            self.vr.value(),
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
            self.vr.value(),
            Opcode::InformationAck,
        )
        .with_flags(false, nak, self.choked);
        self.acked(effects);
        effects.send(header, Bytes::new());
    }

    /// V(R) has gone out: nothing is pending for T2.
    fn acked(&mut self, effects: &mut Effects) {
        self.last_acked = self.vr;
        self.stop_t2(effects);
    }

    fn send_request(&mut self, effects: &mut Effects, request: &ConnectRequestInfo) {
        let header = TransportHeader::new(
            self.local.index,
            self.local.id,
            0,
            0,
            Opcode::ConnectRequest,
        );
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
        let info = ConnectAckInfo {
            window: self.window.get(),
        };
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
        let va = self.unacked.va();
        let Ok(count) = self.unacked.acknowledge(Seq::wire(nr)) else {
            // Not an acknowledgment of anything we sent.
            return;
        };
        if count > 0 {
            if let Some((seq, since)) = self.measuring
                && seq.distance_from(va) < count
            {
                self.rtt.update(now.duration_since(since));
                self.measuring = None;
            }
            self.retries = 0;
            self.naks = 0;
            if self.unacked.is_empty() {
                self.stop_t1(effects);
            } else {
                self.restart_t1(effects, self.rto());
            }
        }
        self.peer_choked = choke;
        if nak
            && self.naks < self.params.n2
            && let Some((seq, first)) = self.unacked.oldest().map(|(seq, held)| (seq, held.clone()))
        {
            // The far end has a gap: the oldest unacknowledged frame
            // again, and its round trip no longer counts.  At most N2
            // times in a row with nothing acknowledged since: a far
            // end that answers every resend with another NAK would
            // otherwise have the circuit resend as fast as the link
            // takes it, uncounted, and past that it waits for T1 (the
            // class of linux-netdev/mod-orphan PR 8; ukza-1nl.26).
            self.naks += 1;
            self.measuring = None;
            self.send_information(effects, remote, seq, &first);
        }
        self.pump(now, effects, remote);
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
        let seq = Seq::wire(seq);
        if seq == self.vr {
            self.vr = self.vr.next();
            effects.tell(Indication::Data { data, more_follows });
            while let Some(Held { more_follows, data }) = self.reseq.remove(&self.vr) {
                self.vr = self.vr.next();
                effects.tell(Indication::Data { data, more_follows });
            }
            if self.vr.distance_from(self.last_acked) >= self.window.get() {
                self.send_ack(effects, remote, false);
            } else if !self.t2_running {
                self.t2_running = true;
                effects.timers.t2 = Some(TimerChange::Start(self.params.ack_delay));
            }
        } else if seq.distance_from(self.vr) < self.window.get() {
            // Ahead of us: kept, and the far end told what we need.
            self.reseq.entry(seq).or_insert(Held { more_follows, data });
            self.send_ack(effects, remote, true);
        } else {
            // Behind us: our acknowledgment was lost.
            self.send_ack(effects, remote, false);
        }
    }

    // --- timers and closing ---

    /// T1 from the round trip, never under the floor.
    fn rto(&self) -> Duration {
        self.rtt.rto().max(self.params.min_rto)
    }

    /// T1 after `retries` expiries: doubled each time up to 2^4, and
    /// never over the cap.
    fn rto_backoff(&self) -> Duration {
        let doubled = self.rto() * (1u32 << self.retries.min(4));
        doubled.min(self.params.max_rto)
    }

    fn start_t1(&mut self, effects: &mut Effects) {
        self.restart_t1(effects, self.rto_backoff());
    }

    fn restart_t1(&mut self, effects: &mut Effects, after: Duration) {
        self.t1_running = true;
        effects.timers.t1 = Some(TimerChange::Start(after));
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
        self.outbox.clear();
        self.unacked.restart();
        self.reseq.clear();
        effects.tell(Indication::Closed(why));
    }
}

// ---------------------------------------------------------------------------
// Demultiplexing
// ---------------------------------------------------------------------------

/// A node's circuits, by our name for each.
#[derive(Debug, Clone, Default)]
pub struct Circuits {
    names: Allocator,
    circuits: BTreeMap<CircuitId, Circuit>,
}

/// A frame's circuit, found or made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Demuxed {
    /// The circuit named, and what the frame did.
    On(CircuitId, Effects),
    /// No circuit answers to the name.
    Unknown(CircuitId),
}

impl Circuits {
    /// Open a circuit to `node` for `user`; see [`Circuit::connect`].
    pub fn connect(
        &mut self,
        node: station::Id,
        user: station::Id,
        origin: station::Id,
        params: Params,
    ) -> (CircuitId, Effects) {
        let local = self.names.allocate();
        let (circuit, effects) = Circuit::connect(local, node, user, origin, params);
        self.circuits.insert(local, circuit);
        (local, effects)
    }

    /// A frame from `origin`: to the circuit it names, or to a new one
    /// for a connect request.  A connect request sent again finds the
    /// circuit it made.  A frame whose circuit closed removes it.
    pub fn on_frame(
        &mut self,
        now: Instant,
        origin: station::Id,
        header: &TransportHeader,
        info: Bytes,
        params: &Params,
    ) -> Demuxed {
        let named = CircuitId::new(header.circuit_index(), header.circuit_id());
        let local = if header.opcode() == Opcode::ConnectRequest {
            let Ok(request) = ConnectRequestInfo::parse(&info) else {
                return Demuxed::Unknown(named);
            };
            let again = self
                .circuits
                .values()
                .find(|c| c.remote_node == origin && c.remote() == Some(named) && !c.is_closed())
                .map(Circuit::local);
            if let Some(local) = again {
                local
            } else {
                let local = self.names.allocate();
                let (circuit, effects) =
                    Circuit::answer(local, origin, header, &request, params.clone());
                self.circuits.insert(local, circuit);
                return Demuxed::On(local, effects);
            }
        } else {
            named
        };
        match self.drive(local, |c| c.on_frame(now, header, info)) {
            Some(effects) => Demuxed::On(local, effects),
            None => Demuxed::Unknown(named),
        }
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
