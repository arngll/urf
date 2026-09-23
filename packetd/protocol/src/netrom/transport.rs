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
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    fn params() -> Params {
        Params {
            window: Window::new(4).unwrap(),
            paclen: NonZeroUsize::new(236).unwrap(),
            n2: 3,
            ack_delay: Duration::from_secs(1),
            srtt: None,
            min_rto: Duration::from_secs(3),
            max_rto: Duration::from_secs(600),
        }
    }

    fn windowed(frames: u8) -> Params {
        Params {
            window: Window::new(frames).unwrap(),
            ..params()
        }
    }

    const RTO: Duration = Duration::from_secs(3);
    const LOCAL: CircuitId = CircuitId::new(1, 1);
    const REMOTE: CircuitId = CircuitId::new(10, 20);

    fn t0() -> Instant {
        Instant::now()
    }

    fn hdr(circuit: CircuitId, tx: u8, rx: u8, opcode: Opcode) -> TransportHeader {
        TransportHeader::new(circuit.index, circuit.id, tx, rx, opcode)
    }

    /// A frame from the far end, which names our circuit.
    fn info(seq: u8, nr: u8, data: &'static [u8]) -> (TransportHeader, Bytes) {
        (
            hdr(LOCAL, seq, nr, Opcode::Information),
            Bytes::from_static(data),
        )
    }

    fn iack(nr: u8) -> TransportHeader {
        hdr(LOCAL, 0, nr, Opcode::InformationAck)
    }

    fn connecting(params: Params) -> (Circuit, Effects) {
        Circuit::connect(LOCAL, id("N7LEM"), id("NJ7P-5"), id("NJ7P"), params)
    }

    fn connected(params: Params) -> Circuit {
        let (mut c, _) = connecting(params);
        let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
        let effects = c.on_frame(t0(), &ack, Bytes::from_static(&[127]));
        assert!(matches!(
            effects.indications[..],
            [Indication::Connected { .. }]
        ));
        c
    }

    fn sent(effects: &Effects) -> Vec<(u8, u8, Opcode, &[u8])> {
        effects
            .transmit
            .iter()
            .map(|o| {
                (
                    o.header.tx_seq(),
                    o.header.rx_seq(),
                    o.header.opcode(),
                    &o.info[..],
                )
            })
            .collect()
    }

    fn data(effects: &Effects) -> Vec<&[u8]> {
        effects
            .indications
            .iter()
            .filter_map(|i| match i {
                Indication::Data { data, .. } => Some(&data[..]),
                _ => None,
            })
            .collect()
    }

    // --- connecting ---

    #[test]
    fn a_connect_request_names_us_and_says_the_window_user_and_node() {
        let (c, effects) = connecting(params());
        assert_eq!(effects.transmit.len(), 1);
        let out = &effects.transmit[0];
        assert_eq!(out.header, hdr(LOCAL, 0, 0, Opcode::ConnectRequest));
        let request = ConnectRequestInfo::parse(&out.info).unwrap();
        assert_eq!(
            request,
            ConnectRequestInfo {
                window: 4,
                user: id("NJ7P-5"),
                node: id("NJ7P"),
            }
        );
        assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));
        assert_eq!(effects.indications, vec![]);
        assert!(!c.is_connected());
        assert_eq!(c.remote(), None);
        assert_eq!(c.remote_node(), id("N7LEM"));
        assert_eq!(LOCAL.to_string(), "1/1");
    }

    #[test]
    fn a_connect_ack_makes_the_circuit_at_the_smaller_window_and_stops_t1() {
        let (mut c, _) = connecting(params());
        let ack = hdr(LOCAL, REMOTE.index, REMOTE.id, Opcode::ConnectAck);
        let effects = c.on_frame(t0(), &ack, Bytes::from_static(&[2]));
        assert_eq!(
            effects.indications,
            vec![Indication::Connected {
                window: Window::new(2).unwrap()
            }]
        );
        assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
        assert_eq!(effects.transmit, vec![]);
        assert!(c.is_connected());
        assert_eq!(c.remote(), Some(REMOTE));
        assert_eq!(c.window(), Window::new(2).unwrap());

        // A window bigger than ours, or none, is ours.
        let (mut c, _) = connecting(params());
        let effects = c.on_frame(t0(), &ack, Bytes::from_static(&[100]));
        assert_eq!(
            effects.indications,
            vec![Indication::Connected {
                window: Window::new(4).unwrap()
            }]
        );
        let (mut c, _) = connecting(params());
        let effects = c.on_frame(t0(), &ack, Bytes::new());
        assert_eq!(
            effects.indications,
            vec![Indication::Connected {
                window: Window::new(4).unwrap()
            }]
        );
    }

    #[test]
    fn a_connect_ack_with_choke_is_a_refusal() {
        let (mut c, _) = connecting(params());
        let refused = hdr(LOCAL, 0, 0, Opcode::ConnectAck).with_flags(false, false, true);
        let effects = c.on_frame(t0(), &refused, Bytes::new());
        assert_eq!(
            effects.indications,
            vec![Indication::Closed(Closed::Refused)]
        );
        assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
        assert!(c.is_closed());
        assert_eq!(Closed::Refused.to_string(), "refused");
    }

    #[test]
    fn a_connect_request_goes_again_on_t1_with_backoff_and_is_given_up_at_n2() {
        let (mut c, first) = connecting(Params { n2: 2, ..params() });
        let effects = c.t1_expired(t0());
        assert_eq!(effects.transmit, first.transmit);
        assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO * 2)));
        let effects = c.t1_expired(t0());
        assert_eq!(effects.transmit, first.transmit);
        assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO * 4)));
        let effects = c.t1_expired(t0());
        assert_eq!(effects.transmit, vec![]);
        assert_eq!(
            effects.indications,
            vec![Indication::Closed(Closed::Timeout)]
        );
        assert_eq!(effects.timers.t1, None, "it was not running");
        assert!(c.is_closed());
    }

    #[test]
    fn giving_up_while_connecting_closes_without_a_word() {
        let (mut c, _) = connecting(params());
        let effects = c.disconnect();
        assert_eq!(effects.transmit, vec![]);
        assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
        assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    }

    // --- being connected to ---

    fn request(window: u8) -> (TransportHeader, ConnectRequestInfo) {
        (
            hdr(CircuitId::new(7, 9), 0, 0, Opcode::ConnectRequest),
            ConnectRequestInfo {
                window,
                user: id("N7LEM-3"),
                node: id("N7LEM"),
            },
        )
    }

    #[test]
    fn a_request_from_the_far_end_is_an_indication_and_accept_answers_it() {
        let (header, info) = request(3);
        let (mut c, effects) = Circuit::answer(LOCAL, id("N7LEM"), &header, &info, params());
        assert_eq!(
            effects.indications,
            vec![Indication::ConnectRequest {
                node: id("N7LEM"),
                user: id("N7LEM-3"),
                window: Window::new(3).unwrap(),
            }]
        );
        assert_eq!(effects.transmit, vec![]);
        assert_eq!(c.remote(), Some(CircuitId::new(7, 9)));
        assert!(!c.is_connected());

        let effects = c.accept();
        assert_eq!(
            effects.transmit,
            vec![Outgoing {
                header: hdr(
                    CircuitId::new(7, 9),
                    LOCAL.index,
                    LOCAL.id,
                    Opcode::ConnectAck
                ),
                info: Bytes::from_static(&[3]),
            }]
        );
        assert_eq!(effects.timers, Timers::default());
        assert!(c.is_connected());
        assert_eq!(c.window(), Window::new(3).unwrap());

        // The request again: our acknowledgment was lost, so again.
        let again = c.on_frame(t0(), &header, Bytes::copy_from_slice(&info.encode()));
        assert_eq!(again.transmit, effects.transmit);
        assert_eq!(again.indications, vec![]);
        // Accepting twice does nothing.
        assert_eq!(c.accept(), Effects::default());
    }

    #[test]
    fn a_proposed_window_of_zero_or_too_big_is_ours() {
        for proposed in [0, 200] {
            let (header, info) = request(proposed);
            let (_, effects) = Circuit::answer(LOCAL, id("N7LEM"), &header, &info, params());
            assert!(matches!(
                effects.indications[0],
                Indication::ConnectRequest { window, .. } if window == Window::new(4).unwrap()
            ));
        }
    }

    #[test]
    fn refuse_answers_with_choke_and_closes() {
        let (header, info) = request(4);
        let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), &header, &info, params());
        let effects = c.refuse();
        assert_eq!(
            effects.transmit,
            vec![Outgoing {
                header: hdr(
                    CircuitId::new(7, 9),
                    LOCAL.index,
                    LOCAL.id,
                    Opcode::ConnectAck
                )
                .with_flags(false, false, true),
                info: Bytes::new(),
            }]
        );
        assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
        assert!(c.is_closed());
        // A disconnect while the request waits is a refusal too.
        let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), &header, &info, params());
        assert_eq!(c.disconnect(), effects);
    }

    // --- sending ---

    #[test]
    fn send_numbers_frames_piggybacks_v_r_and_holds_what_the_window_cannot_take() {
        let mut c = connected(windowed(2));
        let a = c.send(t0(), Bytes::from_static(b"a"));
        assert_eq!(sent(&a), vec![(0, 0, Opcode::Information, &b"a"[..])]);
        assert_eq!(a.timers.t1, Some(TimerChange::Start(RTO)));
        let b = c.send(t0(), Bytes::from_static(b"b"));
        assert_eq!(sent(&b), vec![(1, 0, Opcode::Information, &b"b"[..])]);
        assert_eq!(b.timers.t1, None, "already running");
        let held = c.send(t0(), Bytes::from_static(b"c"));
        assert_eq!(held.transmit, vec![]);
        assert_eq!(c.queued(), 1);
        assert_eq!(c.outstanding(), 2);
        assert_eq!(
            c.send(t0(), Bytes::from_static(b"d")).transmit,
            vec![],
            "queued behind"
        );

        // An acknowledgment of the first lets the third go.
        let effects = c.on_frame(t0(), &iack(1), Bytes::new());
        assert_eq!(sent(&effects), vec![(2, 0, Opcode::Information, &b"c"[..])]);
        assert_eq!(
            effects.timers.t1,
            Some(TimerChange::Start(RTO)),
            "restarted"
        );
        assert_eq!(c.queued(), 1);
        assert_eq!(c.outstanding(), 2);
        assert_eq!(c.remote(), Some(REMOTE));
        assert_eq!(
            effects.transmit[0].header.circuit_index(),
            REMOTE.index,
            "frames name the far end's circuit"
        );
    }

    #[test]
    fn an_ack_releases_frames_all_clear_stops_t1_and_a_wild_ack_is_ignored() {
        let mut c = connected(params());
        for d in [b"a", b"b", b"c"] {
            let _ = c.send(t0(), Bytes::from_static(d));
        }
        assert_eq!(c.outstanding(), 3);
        // Nothing new.
        let effects = c.on_frame(t0(), &iack(0), Bytes::new());
        assert_eq!(effects, Effects::default());
        // Beyond what was sent.
        let effects = c.on_frame(t0(), &iack(5), Bytes::new());
        assert_eq!(effects, Effects::default());
        assert_eq!(c.outstanding(), 3);
        // Behind what was acknowledged, later.
        let effects = c.on_frame(t0(), &iack(2), Bytes::new());
        assert_eq!(c.outstanding(), 1);
        assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));
        let effects = c.on_frame(t0(), &iack(1), Bytes::new());
        assert_eq!(effects, Effects::default());
        // All clear.
        let effects = c.on_frame(t0(), &iack(3), Bytes::new());
        assert_eq!(c.outstanding(), 0);
        assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
    }

    #[test]
    fn a_nak_sends_the_oldest_unacknowledged_frame_again() {
        let mut c = connected(params());
        for d in [b"a", b"b", b"c"] {
            let _ = c.send(t0(), Bytes::from_static(d));
        }
        let nak = iack(1).with_flags(false, true, false);
        let effects = c.on_frame(t0(), &nak, Bytes::new());
        assert_eq!(sent(&effects), vec![(1, 0, Opcode::Information, &b"b"[..])]);
        assert_eq!(c.outstanding(), 2);
        // A NAK with nothing outstanding asks for nothing.
        let effects = c.on_frame(t0(), &iack(3).with_flags(false, true, false), Bytes::new());
        assert_eq!(effects.transmit, vec![]);
    }

    #[test]
    fn a_nak_for_every_resend_is_answered_at_once_only_n2_times() {
        // The class of linux-netdev/mod-orphan PR 8, on the NET/ROM
        // NAK: a far end that answers every resend with another would
        // otherwise have the circuit resend as fast as the link takes
        // it, uncounted (ukza-1nl.26).
        let mut c = connected(params());
        for d in [b"a", b"b"] {
            let _ = c.send(t0(), Bytes::from_static(d));
        }
        let nak = || iack(0).with_flags(false, true, false);
        for _ in 0..params().n2 {
            let effects = c.on_frame(t0(), &nak(), Bytes::new());
            assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"a"[..])]);
        }
        let effects = c.on_frame(t0(), &nak(), Bytes::new());
        assert_eq!(effects.transmit, vec![], "past N2 the far end waits for T1");
        // A frame that got through resets the count.
        let effects = c.on_frame(t0(), &iack(1).with_flags(false, true, false), Bytes::new());
        assert_eq!(sent(&effects), vec![(1, 0, Opcode::Information, &b"b"[..])]);
    }

    #[test]
    fn a_choke_holds_sending_until_it_is_withdrawn_or_t1_gives_up_waiting() {
        let mut c = connected(params());
        let _ = c.send(t0(), Bytes::from_static(b"a"));
        let choke = iack(1).with_flags(false, false, true);
        let effects = c.on_frame(t0(), &choke, Bytes::new());
        assert!(c.peer_choked());
        assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
        let effects = c.send(t0(), Bytes::from_static(b"b"));
        assert_eq!(effects.transmit, vec![]);
        assert_eq!(c.queued(), 1);
        // Withdrawn: what waited goes.
        let effects = c.on_frame(t0(), &iack(1), Bytes::new());
        assert!(!c.peer_choked());
        assert_eq!(sent(&effects), vec![(1, 0, Opcode::Information, &b"b"[..])]);
        assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));

        // Choked with a frame outstanding: T1 runs, and its expiry
        // stops waiting on the choke.
        let effects = c.on_frame(t0(), &iack(1).with_flags(false, false, true), Bytes::new());
        assert_eq!(effects, Effects::default());
        let _ = c.send(t0(), Bytes::from_static(b"c"));
        assert_eq!(c.queued(), 1);
        let effects = c.t1_expired(t0());
        assert!(!c.peer_choked());
        assert_eq!(
            sent(&effects),
            vec![
                (1, 0, Opcode::Information, &b"b"[..]),
                (2, 0, Opcode::Information, &b"c"[..])
            ]
        );
    }

    #[test]
    fn t1_sends_everything_unacknowledged_again_with_backoff_and_gives_up_at_n2() {
        let mut c = connected(params());
        for d in [b"a", b"b"] {
            let _ = c.send(t0(), Bytes::from_static(d));
        }
        let expected: Vec<(u8, u8, Opcode, &[u8])> = vec![
            (0, 0, Opcode::Information, b"a"),
            (1, 0, Opcode::Information, b"b"),
        ];
        for (retry, after) in [(1u32, 6u64), (2, 12), (3, 24)] {
            let effects = c.t1_expired(t0());
            assert_eq!(sent(&effects), expected, "retry {retry}");
            assert_eq!(
                effects.timers.t1,
                Some(TimerChange::Start(Duration::from_secs(after)))
            );
        }
        let effects = c.t1_expired(t0());
        assert_eq!(
            sent(&effects),
            vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]
        );
        assert_eq!(
            effects.indications,
            vec![Indication::Closed(Closed::Timeout)]
        );
        assert!(c.is_closed());
        assert_eq!(c.outstanding(), 0);
    }

    #[test]
    fn backoff_is_capped_at_max_rto_and_progress_resets_it() {
        let mut c = connected(Params {
            n2: 10,
            max_rto: Duration::from_secs(10),
            ..params()
        });
        let _ = c.send(t0(), Bytes::from_static(b"a"));
        let starts: Vec<_> = (0..6).map(|_| c.t1_expired(t0()).timers.t1).collect();
        let s = |n| Some(TimerChange::Start(Duration::from_secs(n)));
        assert_eq!(starts, vec![s(6), s(10), s(10), s(10), s(10), s(10)]);
        let _ = c.on_frame(t0(), &iack(1), Bytes::new());
        let effects = c.send(t0(), Bytes::from_static(b"b"));
        assert_eq!(effects.timers.t1, s(3), "retries forgotten on progress");
    }

    #[test]
    fn a_round_trip_is_measured_on_the_first_frame_and_not_after_a_retransmit() {
        let mut c = connected(params());
        let start = t0();
        let _ = c.send(start, Bytes::from_static(b"a"));
        let _ = c.send(start, Bytes::from_static(b"b"));
        // Acknowledged after two seconds: SRTT 2 s, RTTVAR 1 s, RTO 6 s.
        let effects = c.on_frame(start + Duration::from_secs(2), &iack(2), Bytes::new());
        assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
        let effects = c.send(start, Bytes::from_static(b"c"));
        assert_eq!(
            effects.timers.t1,
            Some(TimerChange::Start(Duration::from_secs(6)))
        );
        // Sent again on T1: Karn says the round trip of that frame is
        // not to be trusted, so an answer an hour later changes nothing.
        let _ = c.t1_expired(start);
        let _ = c.on_frame(start + Duration::from_secs(3600), &iack(3), Bytes::new());
        let effects = c.send(start, Bytes::from_static(b"d"));
        assert_eq!(
            effects.timers.t1,
            Some(TimerChange::Start(Duration::from_secs(6)))
        );
    }

    #[test]
    fn sequence_numbers_wrap() {
        let mut c = connected(windowed(2));
        c.unacked.skip_to(Seq::wire(255));
        let _ = c.send(t0(), Bytes::from_static(b"a"));
        let effects = c.send(t0(), Bytes::from_static(b"b"));
        assert_eq!(sent(&effects), vec![(0, 0, Opcode::Information, &b"b"[..])]);
        assert_eq!(c.outstanding(), 2);
        let _ = c.on_frame(t0(), &iack(1), Bytes::new());
        assert_eq!(c.outstanding(), 0);
        assert_eq!(c.unacked.va(), Seq::wire(1));
    }

    #[test]
    fn data_is_split_at_paclen_with_more_follows() {
        let mut c = connected(Params {
            paclen: NonZeroUsize::new(4).unwrap(),
            ..params()
        });
        let effects = c.send(t0(), Bytes::from_static(b"0123456789"));
        let pieces: Vec<(bool, &[u8])> = effects
            .transmit
            .iter()
            .map(|o| (o.header.more_follows(), &o.info[..]))
            .collect();
        assert_eq!(
            pieces,
            vec![(true, &b"0123"[..]), (true, b"4567"), (false, b"89")]
        );
        assert_eq!(c.send(t0(), Bytes::new()), Effects::default());
    }

    #[test]
    fn a_send_on_a_circuit_that_is_not_connected_does_nothing() {
        let (mut c, _) = connecting(params());
        assert_eq!(c.send(t0(), Bytes::from_static(b"a")), Effects::default());
        assert_eq!(c.t2_expired(), Effects::default());
        let (header, info) = request(4);
        let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), &header, &info, params());
        assert_eq!(c.send(t0(), Bytes::from_static(b"a")), Effects::default());
        assert_eq!(c.t1_expired(t0()), Effects::default());
    }

    // --- receiving ---

    #[test]
    fn data_in_order_is_delivered_and_acknowledged_after_t2_or_when_the_window_fills() {
        let mut c = connected(windowed(2));
        let (h, d) = info(0, 0, b"one");
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(data(&effects), vec![&b"one"[..]]);
        assert_eq!(effects.transmit, vec![]);
        assert_eq!(
            effects.timers.t2,
            Some(TimerChange::Start(Duration::from_secs(1)))
        );
        let effects = c.t2_expired();
        assert_eq!(
            sent(&effects),
            vec![(0, 1, Opcode::InformationAck, &b""[..])]
        );
        assert_eq!(effects.timers.t2, None, "it had run out");

        let (h, d) = info(1, 0, b"two");
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(
            effects.timers.t2,
            Some(TimerChange::Start(Duration::from_secs(1)))
        );
        let (h, d) = info(2, 0, b"three");
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(data(&effects), vec![&b"three"[..]]);
        assert_eq!(
            sent(&effects),
            vec![(0, 3, Opcode::InformationAck, &b""[..])]
        );
        assert_eq!(
            effects.timers.t2,
            Some(TimerChange::Stop),
            "the window filled"
        );
    }

    #[test]
    fn a_frame_ahead_is_kept_and_answered_with_a_nak_and_delivered_in_order_later() {
        let mut c = connected(params());
        let (h, d) = info(1, 0, b"1");
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(data(&effects), Vec::<&[u8]>::new());
        assert_eq!(effects.transmit.len(), 1);
        assert_eq!(effects.transmit[0].header.opcode(), Opcode::InformationAck);
        assert_eq!(effects.transmit[0].header.rx_seq(), 0);
        assert!(effects.transmit[0].header.nak());
        for (seq, d) in [(3u8, b"3"), (2, b"2"), (1, b"1")] {
            let (h, d) = info(seq, 0, d);
            let effects = c.on_frame(t0(), &h, d);
            assert!(effects.transmit[0].header.nak(), "still missing 0");
        }
        let (h, d) = info(0, 0, b"0");
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(data(&effects), vec![&b"0"[..], b"1", b"2", b"3"]);
        // Four unacknowledged fills the window: acknowledged at once,
        // with nothing more to ask for.
        assert_eq!(
            sent(&effects),
            vec![(0, 4, Opcode::InformationAck, &b""[..])]
        );
        assert!(!effects.transmit[0].header.nak());
        assert_eq!(c.reseq.len(), 0);
    }

    #[test]
    fn a_frame_that_arrives_twice_is_delivered_once_wherever_its_copies_land() {
        let mut c = connected(params());
        let (h, d) = info(1, 0, b"1");
        assert_eq!(data(&c.on_frame(t0(), &h, d)), Vec::<&[u8]>::new());
        // The copy ahead again: kept once, still missing 0.
        let (h, d) = info(1, 0, b"1");
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(data(&effects), Vec::<&[u8]>::new());
        assert!(effects.transmit[0].header.nak());
        let (h, d) = info(0, 0, b"0");
        assert_eq!(data(&c.on_frame(t0(), &h, d)), vec![&b"0"[..], b"1"]);
        // Both again, behind now: acknowledged, delivered no more.
        for (seq, d) in [(0u8, b"0"), (1, b"1")] {
            let (h, d) = info(seq, 0, d);
            let effects = c.on_frame(t0(), &h, d);
            assert_eq!(data(&effects), Vec::<&[u8]>::new());
            assert_eq!(effects.transmit[0].header.rx_seq(), 2);
            assert!(!effects.transmit[0].header.nak());
        }
        assert_eq!(c.vr, Seq::wire(2));
        assert_eq!(c.reseq.len(), 0);
    }

    #[test]
    fn a_frame_behind_is_answered_with_an_ack_and_one_beyond_the_window_is_dropped() {
        let mut c = connected(windowed(2));
        let (h, d) = info(0, 0, b"0");
        let _ = c.on_frame(t0(), &h, d);
        let _ = c.t2_expired();
        // Our acknowledgment was lost: the frame again.
        let (h, d) = info(0, 0, b"0");
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(data(&effects), Vec::<&[u8]>::new());
        assert_eq!(
            sent(&effects),
            vec![(0, 1, Opcode::InformationAck, &b""[..])]
        );
        // Beyond the window: not kept, and answered the same way.
        let (h, d) = info(3, 0, b"3");
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(
            sent(&effects),
            vec![(0, 1, Opcode::InformationAck, &b""[..])]
        );
        assert_eq!(c.reseq.len(), 0);
    }

    #[test]
    fn a_frame_takes_the_acknowledgment_with_it_when_there_is_one_to_send() {
        let mut c = connected(params());
        let (h, d) = info(0, 0, b"in");
        let _ = c.on_frame(t0(), &h, d);
        let effects = c.send(t0(), Bytes::from_static(b"out"));
        assert_eq!(
            sent(&effects),
            vec![(0, 1, Opcode::Information, &b"out"[..])]
        );
        assert_eq!(effects.timers.t2, Some(TimerChange::Stop));
        // Nothing owed: T2 does not start again for a frame behind.
        let (h, d) = info(0, 0, b"in");
        let effects = c.on_frame(t0(), &h, d);
        assert_eq!(effects.timers.t2, None);
    }

    #[test]
    fn a_frames_own_acknowledgment_counts_and_a_gap_it_reports_is_answered() {
        let mut c = connected(params());
        for d in [b"a", b"b"] {
            let _ = c.send(t0(), Bytes::from_static(d));
        }
        // The far end's frame acknowledges our first and NAKs.
        let (h, d) = info(0, 1, b"x");
        let effects = c.on_frame(t0(), &h.with_flags(false, true, false), d);
        assert_eq!(c.outstanding(), 1);
        assert_eq!(
            sent(&effects),
            vec![(1, 1, Opcode::Information, &b"b"[..])],
            "b again, acknowledging x"
        );
        assert_eq!(data(&effects), vec![&b"x"[..]]);
        assert_eq!(effects.timers.t2, None, "the acknowledgment rode on b");
    }

    #[test]
    fn no_room_is_our_choke_at_once_and_room_again_withdraws_it() {
        let mut c = connected(params());
        let effects = c.room(false);
        assert!(c.choked());
        assert_eq!(effects.transmit.len(), 1);
        assert!(effects.transmit[0].header.choke());
        assert_eq!(effects.transmit[0].header.opcode(), Opcode::InformationAck);
        assert_eq!(c.room(false), Effects::default(), "said once");
        let effects = c.send(t0(), Bytes::from_static(b"a"));
        assert!(effects.transmit[0].header.choke(), "every frame says so");
        let effects = c.room(true);
        assert!(!c.choked());
        assert!(!effects.transmit[0].header.choke());
        // Before the circuit is up, it is only remembered.
        let (mut c, _) = connecting(params());
        assert_eq!(c.room(false), Effects::default());
        assert!(c.choked());
    }

    // --- disconnecting ---

    #[test]
    fn a_disconnect_waits_for_what_the_session_wrote_to_be_acknowledged() {
        let mut c = connected(params());

        // The session says a greeting and is done with the circuit.
        let effects = c.send(t0(), Bytes::from_static(b"greeting"));
        assert_eq!(
            sent(&effects),
            vec![(0, 0, Opcode::Information, &b"greeting"[..])]
        );
        let effects = c.disconnect();
        assert_eq!(
            sent(&effects),
            vec![],
            "the far end has not said it has the greeting"
        );
        assert!(c.is_connected());
        assert_eq!(c.outstanding(), 1);

        // The far end acknowledges it: the disconnect request goes now.
        let effects = c.on_frame(t0(), &iack(1), Bytes::new());
        assert_eq!(
            sent(&effects),
            vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]
        );
        assert!(!c.is_connected());
    }

    #[test]
    fn a_disconnect_waits_for_what_the_far_end_choked() {
        let mut c = connected(params());

        // The far end chokes us, so nothing the session writes goes.
        let choke = iack(0).with_flags(false, false, true);
        let _ = c.on_frame(t0(), &choke, Bytes::new());
        let effects = c.send(t0(), Bytes::from_static(b"greeting"));
        assert_eq!(sent(&effects), vec![], "the far end is choked");
        let effects = c.disconnect();
        assert_eq!(sent(&effects), vec![]);
        assert_eq!(c.queued(), 1, "the greeting is still waiting");

        // The choke lifts: the greeting goes, and the disconnect
        // request waits for its acknowledgment.
        let effects = c.on_frame(t0(), &iack(0), Bytes::new());
        assert_eq!(
            sent(&effects),
            vec![(0, 0, Opcode::Information, &b"greeting"[..])]
        );
        let effects = c.on_frame(t0(), &iack(1), Bytes::new());
        assert_eq!(
            sent(&effects),
            vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]
        );
    }

    #[test]
    fn nothing_the_session_writes_after_its_goodbye_is_taken() {
        let mut c = connected(params());
        let _ = c.send(t0(), Bytes::from_static(b"greeting"));
        let _ = c.disconnect();

        let effects = c.send(t0(), Bytes::from_static(b"too late"));
        assert_eq!(sent(&effects), vec![]);
        assert_eq!(c.queued(), 0, "the goodbye was the last thing it said");
    }

    #[test]
    fn disconnect_asks_and_the_ack_closes_and_t1_asks_again() {
        let mut c = connected(params());
        let (h, d) = info(0, 0, b"in");
        let _ = c.on_frame(t0(), &h, d);
        let effects = c.disconnect();
        assert_eq!(
            sent(&effects),
            vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]
        );
        assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO)));
        assert_eq!(effects.timers.t2, Some(TimerChange::Stop));
        assert!(!c.is_connected());
        let effects = c.t1_expired(t0());
        assert_eq!(
            sent(&effects),
            vec![(0, 0, Opcode::DisconnectRequest, &b""[..])]
        );
        assert_eq!(effects.timers.t1, Some(TimerChange::Start(RTO * 2)));
        let ack = hdr(LOCAL, 0, 0, Opcode::DisconnectAck);
        let effects = c.on_frame(t0(), &ack, Bytes::new());
        assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
        assert_eq!(effects.timers.t1, Some(TimerChange::Stop));
        assert!(c.is_closed());
        assert_eq!(c.disconnect(), Effects::default());
    }

    #[test]
    fn the_far_ends_disconnect_request_is_acknowledged_and_closes() {
        let request = hdr(LOCAL, 0, 0, Opcode::DisconnectRequest);
        let mut c = connected(params());
        let effects = c.on_frame(t0(), &request, Bytes::new());
        assert_eq!(
            sent(&effects),
            vec![(0, 0, Opcode::DisconnectAck, &b""[..])]
        );
        assert_eq!(effects.indications, vec![Indication::Closed(Closed::Peer)]);
        // Both asked at once: theirs is acknowledged and ours is done.
        let mut c = connected(params());
        let _ = c.disconnect();
        let effects = c.on_frame(t0(), &request, Bytes::new());
        assert_eq!(
            sent(&effects),
            vec![(0, 0, Opcode::DisconnectAck, &b""[..])]
        );
        assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
        // While their request waits on the session: they gave up.
        let (header, info) = request_from_far_end();
        let (mut c, _) = Circuit::answer(LOCAL, id("N7LEM"), &header, &info, params());
        let effects = c.on_frame(t0(), &request, Bytes::new());
        assert_eq!(effects.indications, vec![Indication::Closed(Closed::Peer)]);
        assert_eq!(Closed::Peer.to_string(), "disconnected by the far end");
    }

    fn request_from_far_end() -> (TransportHeader, ConnectRequestInfo) {
        request(4)
    }

    #[test]
    fn frames_that_do_not_belong_to_the_state_are_ignored() {
        let mut c = connected(params());
        let ack = hdr(LOCAL, 0, 0, Opcode::DisconnectAck);
        assert_eq!(c.on_frame(t0(), &ack, Bytes::new()), Effects::default());
        let cack = hdr(LOCAL, 5, 5, Opcode::ConnectAck);
        assert_eq!(c.on_frame(t0(), &cack, Bytes::new()), Effects::default());
        let (mut c, _) = connecting(params());
        let (h, d) = info(0, 0, b"early");
        assert_eq!(c.on_frame(t0(), &h, d), Effects::default());
        let _ = c.disconnect();
        assert_eq!(c.on_frame(t0(), &cack, Bytes::new()), Effects::default());
    }

    // --- naming and demultiplexing ---

    #[test]
    fn names_go_round_and_the_id_skips_zero() {
        let mut names = Allocator::default();
        assert_eq!(names.allocate(), CircuitId::new(1, 1));
        assert_eq!(names.allocate(), CircuitId::new(2, 2));
        let mut names = Allocator {
            next_index: 255,
            next_id: 255,
        };
        assert_eq!(names.allocate(), CircuitId::new(255, 255));
        assert_eq!(names.allocate(), CircuitId::new(0, 1));
        assert_eq!(Window::new(0), None);
        assert_eq!(Window::new(128), None);
        assert_eq!(Window::MAX.get(), 127);
        assert_eq!(Window::MAX.to_string(), "127");
    }

    #[test]
    fn circuits_are_found_by_our_name_and_a_request_by_the_far_ends() {
        let mut circuits = Circuits::default();
        let (ours, _) = circuits.connect(id("N7LEM"), id("NJ7P-5"), id("NJ7P"), params());
        assert_eq!(ours, CircuitId::new(1, 1));
        let (header, info) = request(4);
        let request_bytes = Bytes::copy_from_slice(&info.encode());
        let Demuxed::On(theirs, effects) =
            circuits.on_frame(t0(), id("N7LEM"), &header, request_bytes.clone(), &params())
        else {
            panic!("a new circuit");
        };
        assert_eq!(theirs, CircuitId::new(2, 2));
        assert!(matches!(
            effects.indications[..],
            [Indication::ConnectRequest { .. }]
        ));
        assert_eq!(circuits.len(), 2);
        // The same request again finds the same circuit.
        let Demuxed::On(again, effects) =
            circuits.on_frame(t0(), id("N7LEM"), &header, request_bytes.clone(), &params())
        else {
            panic!("the same circuit");
        };
        assert_eq!(again, theirs);
        assert_eq!(effects, Effects::default(), "still waiting on the session");
        // From another node it is another circuit.
        let Demuxed::On(other, _) =
            circuits.on_frame(t0(), id("W1AW"), &header, request_bytes.clone(), &params())
        else {
            panic!("a new circuit");
        };
        assert_eq!(other, CircuitId::new(3, 3));
        // A request that does not parse names nothing.
        let broken = circuits.on_frame(t0(), id("W1AW"), &header, Bytes::new(), &params());
        assert_eq!(broken, Demuxed::Unknown(CircuitId::new(7, 9)));

        let effects = circuits.drive(theirs, Circuit::accept).unwrap();
        assert_eq!(effects.transmit[0].header.tx_seq(), theirs.index);
        assert!(circuits.get(theirs).unwrap().is_connected());
        assert_eq!(circuits.iter().count(), 3);

        // A frame names our circuit.
        let (h, d) = (
            hdr(theirs, 0, 0, Opcode::Information),
            Bytes::from_static(b"hi"),
        );
        let Demuxed::On(named, effects) = circuits.on_frame(t0(), id("N7LEM"), &h, d, &params())
        else {
            panic!("found");
        };
        assert_eq!(named, theirs);
        assert_eq!(data(&effects), vec![&b"hi"[..]]);
        let stranger = hdr(CircuitId::new(9, 9), 0, 0, Opcode::Information);
        assert_eq!(
            circuits.on_frame(t0(), id("N7LEM"), &stranger, Bytes::new(), &params()),
            Demuxed::Unknown(CircuitId::new(9, 9))
        );
    }

    #[test]
    fn a_closed_circuit_is_forgotten() {
        let mut circuits = Circuits::default();
        let (ours, _) = circuits.connect(id("N7LEM"), id("NJ7P-5"), id("NJ7P"), params());
        let refused = hdr(ours, 0, 0, Opcode::ConnectAck).with_flags(false, false, true);
        let Demuxed::On(_, effects) =
            circuits.on_frame(t0(), id("N7LEM"), &refused, Bytes::new(), &params())
        else {
            panic!("found");
        };
        assert_eq!(
            effects.indications,
            vec![Indication::Closed(Closed::Refused)]
        );
        assert!(circuits.is_empty());
        assert_eq!(circuits.drive(ours, Circuit::disconnect), None);
        // Given up on by the session, likewise.
        let (ours, _) = circuits.connect(id("N7LEM"), id("NJ7P-5"), id("NJ7P"), params());
        let effects = circuits.drive(ours, Circuit::disconnect).unwrap();
        assert_eq!(effects.indications, vec![Indication::Closed(Closed::Local)]);
        assert!(circuits.is_empty());
    }

    // --- two ends against each other ---

    /// One end with its timers, as the router would keep them.
    struct End {
        circuit: Circuit,
        t1: Option<Duration>,
        t2: Option<Duration>,
        heard: Vec<Indication>,
    }

    impl End {
        fn new(circuit: Circuit, effects: Effects) -> (Self, Vec<Outgoing>) {
            let mut end = Self {
                circuit,
                t1: None,
                t2: None,
                heard: Vec::new(),
            };
            let out = end.note(effects);
            (end, out)
        }

        fn note(&mut self, effects: Effects) -> Vec<Outgoing> {
            for (slot, change) in [
                (&mut self.t1, effects.timers.t1),
                (&mut self.t2, effects.timers.t2),
            ] {
                match change {
                    Some(TimerChange::Start(after)) => *slot = Some(after),
                    Some(TimerChange::Stop) => *slot = None,
                    None => {}
                }
            }
            self.heard.extend(effects.indications);
            effects.transmit
        }

        fn act(&mut self, act: impl FnOnce(&mut Circuit) -> Effects) -> Vec<Outgoing> {
            let effects = act(&mut self.circuit);
            self.note(effects)
        }

        fn take(&mut self) -> Vec<Indication> {
            std::mem::take(&mut self.heard)
        }
    }

    /// Every frame reaches the other end, but those `lose` says, until
    /// both are quiet; then T2 fires where it runs, and the exchange
    /// that starts goes on the same way.
    fn exchange(
        a: &mut End,
        b: &mut End,
        now: Instant,
        mut to_b: Vec<Outgoing>,
        mut to_a: Vec<Outgoing>,
        lose: &mut impl FnMut(&Outgoing) -> bool,
    ) {
        loop {
            while !to_b.is_empty() || !to_a.is_empty() {
                let mut next_to_a = Vec::new();
                for out in to_b.drain(..) {
                    if lose(&out) {
                        continue;
                    }
                    next_to_a.extend(b.act(|c| c.on_frame(now, &out.header, out.info)));
                }
                let mut next_to_b = Vec::new();
                for out in to_a.drain(..) {
                    if lose(&out) {
                        continue;
                    }
                    next_to_b.extend(a.act(|c| c.on_frame(now, &out.header, out.info)));
                }
                to_a = next_to_a;
                to_b = next_to_b;
            }
            let mut fired = false;
            if a.t2.take().is_some() {
                to_b.extend(a.act(Circuit::t2_expired));
                fired = true;
            }
            if b.t2.take().is_some() {
                to_a.extend(b.act(Circuit::t2_expired));
                fired = true;
            }
            if !fired {
                return;
            }
        }
    }

    #[test]
    fn two_circuits_connect_exchange_data_with_a_lost_frame_choke_and_disconnect() {
        let now = t0();
        let mut lost = 0;
        let mut lose_nothing = |_: &Outgoing| false;

        // A asks; B is offered the request and takes it.
        let (a_circuit, effects) = Circuit::connect(
            CircuitId::new(1, 1),
            id("B"),
            id("A-5"),
            id("A"),
            windowed(2),
        );
        let (mut a, to_b) = End::new(a_circuit, effects);
        let request = &to_b[0];
        let info = ConnectRequestInfo::parse(&request.info).unwrap();
        let (b_circuit, effects) = Circuit::answer(
            CircuitId::new(7, 7),
            id("A"),
            &request.header,
            &info,
            windowed(4),
        );
        let (mut b, to_a) = End::new(b_circuit, effects);
        assert!(to_a.is_empty());
        assert_eq!(
            b.take(),
            vec![Indication::ConnectRequest {
                node: id("A"),
                user: id("A-5"),
                window: Window::new(2).unwrap(),
            }]
        );
        let to_a = b.act(Circuit::accept);
        exchange(&mut a, &mut b, now, vec![], to_a, &mut lose_nothing);
        assert_eq!(
            a.take(),
            vec![Indication::Connected {
                window: Window::new(2).unwrap()
            }]
        );
        assert!(a.circuit.is_connected() && b.circuit.is_connected());
        assert_eq!(a.circuit.remote(), Some(CircuitId::new(7, 7)));
        assert_eq!(b.circuit.remote(), Some(CircuitId::new(1, 1)));
        assert_eq!((a.t1, b.t1), (None, None));

        // A sends two frames; the first is lost.  B's NAK on the
        // second brings the first again, and both arrive in order.
        let mut to_b = a.act(|c| c.send(now, Bytes::from_static(b"hello")));
        to_b.extend(a.act(|c| c.send(now, Bytes::from_static(b"world"))));
        let mut lose_first_data = |out: &Outgoing| {
            let first = out.header.opcode() == Opcode::Information && out.header.tx_seq() == 0;
            if first && lost == 0 {
                lost += 1;
                return true;
            }
            false
        };
        exchange(&mut a, &mut b, now, to_b, vec![], &mut lose_first_data);
        assert_eq!(
            b.take(),
            vec![
                Indication::Data {
                    data: Bytes::from_static(b"hello"),
                    more_follows: false
                },
                Indication::Data {
                    data: Bytes::from_static(b"world"),
                    more_follows: false
                },
            ]
        );
        assert_eq!(a.circuit.outstanding(), 0, "both acknowledged");
        assert_eq!(a.t1, None);

        // B answers, in three pieces at its paclen; A hears them in order.
        let to_a = b.act(|c| c.send(now, Bytes::from_static(b"reply")));
        assert_eq!(to_a.len(), 1);
        exchange(&mut a, &mut b, now, vec![], to_a, &mut lose_nothing);
        assert_eq!(
            a.take(),
            vec![Indication::Data {
                data: Bytes::from_static(b"reply"),
                more_follows: false
            }]
        );
        assert_eq!(b.circuit.outstanding(), 0);

        // B has no room: A's next frame waits; room again lets it go.
        let to_a = b.act(|c| c.room(false));
        exchange(&mut a, &mut b, now, vec![], to_a, &mut lose_nothing);
        assert!(a.circuit.peer_choked());
        let to_b = a.act(|c| c.send(now, Bytes::from_static(b"later")));
        assert!(to_b.is_empty());
        assert_eq!(a.circuit.queued(), 1);
        let to_a = b.act(|c| c.room(true));
        exchange(&mut a, &mut b, now, vec![], to_a, &mut lose_nothing);
        assert_eq!(
            b.take(),
            vec![Indication::Data {
                data: Bytes::from_static(b"later"),
                more_follows: false
            }]
        );
        assert_eq!(a.circuit.queued(), 0);
        assert_eq!(a.circuit.outstanding(), 0);

        // A hangs up.
        let to_b = a.act(Circuit::disconnect);
        exchange(&mut a, &mut b, now, to_b, vec![], &mut lose_nothing);
        assert_eq!(a.take(), vec![Indication::Closed(Closed::Local)]);
        assert_eq!(b.take(), vec![Indication::Closed(Closed::Peer)]);
        assert!(a.circuit.is_closed() && b.circuit.is_closed());
        assert_eq!((a.t1, a.t2, b.t1, b.t2), (None, None, None, None));
    }

    #[test]
    fn a_lost_acknowledgment_is_recovered_by_t1() {
        let now = t0();
        let (a_circuit, effects) = Circuit::connect(
            CircuitId::new(1, 1),
            id("B"),
            id("A-5"),
            id("A"),
            windowed(2),
        );
        let (mut a, to_b) = End::new(a_circuit, effects);
        let info = ConnectRequestInfo::parse(&to_b[0].info).unwrap();
        let (b_circuit, effects) = Circuit::answer(
            CircuitId::new(7, 7),
            id("A"),
            &to_b[0].header,
            &info,
            windowed(2),
        );
        let (mut b, _) = End::new(b_circuit, effects);
        let to_a = b.act(Circuit::accept);
        exchange(&mut a, &mut b, now, vec![], to_a, &mut |_| false);
        assert_eq!(a.take().len(), 1);
        assert_eq!(b.take().len(), 1);

        // B's acknowledgment is lost.  A's T1 sends the frame again;
        // B, behind, acknowledges again; A is clear.
        let to_b = a.act(|c| c.send(now, Bytes::from_static(b"once")));
        let mut lose_acks = |out: &Outgoing| out.header.opcode() == Opcode::InformationAck;
        exchange(&mut a, &mut b, now, to_b, vec![], &mut lose_acks);
        assert_eq!(b.take().len(), 1);
        assert_eq!(a.circuit.outstanding(), 1);
        assert_eq!(a.t1, Some(RTO));
        let to_b = a.act(|c| c.t1_expired(now));
        assert_eq!(a.t1, Some(RTO * 2));
        exchange(&mut a, &mut b, now, to_b, vec![], &mut |_| false);
        assert_eq!(b.take(), vec![], "not delivered twice");
        assert_eq!(a.circuit.outstanding(), 0);
        assert_eq!(a.t1, None);
    }

    // --- theorems ---

    mod theorems {
        use super::*;
        use proptest::prelude::*;

        #[derive(Debug, Clone)]
        enum Step {
            Send(u8),
            PeerAck { ahead: u8, nak: bool, choke: bool },
            PeerData { ahead: u8, nr_ahead: u8 },
            PeerAgain,
            T1,
            T2,
            Room(bool),
        }

        fn any_step() -> impl Strategy<Value = Step> {
            prop_oneof![
                3 => (1u8..=3).prop_map(Step::Send),
                3 => (0u8..=5, any::<bool>(), any::<bool>())
                    .prop_map(|(ahead, nak, choke)| Step::PeerAck { ahead, nak, choke }),
                3 => (0u8..=6, 0u8..=5).prop_map(|(ahead, nr_ahead)| Step::PeerData { ahead, nr_ahead }),
                2 => Just(Step::PeerAgain),
                1 => Just(Step::T1),
                1 => Just(Step::T2),
                1 => any::<bool>().prop_map(Step::Room),
            ]
        }

        proptest! {
            #[test]
            fn the_window_holds_and_data_is_delivered_in_order_once(
                steps in prop::collection::vec(any_step(), 0..60),
                window in 1u8..=4,
            ) {
                let mut c = connected(Params {
                    n2: 100,
                    ..windowed(window)
                });
                let now = t0();
                let mut delivered: u8 = 0;
                let mut peer_vs: u8 = 0;
                for step in steps {
                    let effects = match step {
                        Step::Send(n) => {
                            let mut e = Effects::default();
                            for _ in 0..n {
                                e.transmit.extend(c.send(now, Bytes::from_static(b"x")).transmit);
                            }
                            e
                        }
                        Step::PeerAck { ahead, nak, choke } => {
                            let nr = c.unacked.va().advance(ahead).value();
                            c.on_frame(now, &iack(nr).with_flags(false, nak, choke), Bytes::new())
                        }
                        Step::PeerData { ahead, nr_ahead } => {
                            let seq = peer_vs.wrapping_add(ahead);
                            let nr = c.unacked.va().advance(nr_ahead).value();
                            let h = hdr(LOCAL, seq, nr, Opcode::Information);
                            let e = c.on_frame(now, &h, Bytes::from_static(b"y"));
                            // The far end sends in order from its side; what
                            // arrives ahead of that is the reordering we chose.
                            if ahead == 0 {
                                peer_vs = peer_vs.wrapping_add(1);
                            }
                            e
                        }
                        Step::PeerAgain => {
                            // The last in-order frame once more, as a
                            // retransmission after a lost acknowledgment
                            // or a channel that delivers twice would.
                            if peer_vs == 0 {
                                Effects::default()
                            } else {
                                let h = hdr(LOCAL, peer_vs.wrapping_sub(1), c.unacked.va().value(), Opcode::Information);
                                c.on_frame(now, &h, Bytes::from_static(b"y"))
                            }
                        }
                        Step::T1 => {
                            if c.t1_running { c.t1_expired(now) } else { Effects::default() }
                        }
                        Step::T2 => {
                            if c.t2_running { c.t2_expired() } else { Effects::default() }
                        }
                        Step::Room(has_room) => c.room(has_room),
                    };
                    for i in &effects.indications {
                        match i {
                            Indication::Data { .. } => delivered = delivered.wrapping_add(1),
                            other => prop_assert!(false, "{other:?}"),
                        }
                    }
                    prop_assert!(c.is_connected());
                    prop_assert_eq!(c.unacked.vs().distance_from(c.unacked.va()), c.unacked.outstanding());
                    prop_assert!(c.outstanding() <= window);
                    prop_assert!(c.queued() == 0 || c.outstanding() == window || c.peer_choked());
                    prop_assert_eq!(c.t1_running, !c.unacked.is_empty());
                    prop_assert_eq!(c.vr.value(), delivered, "delivered in order, once");
                    for seq in c.reseq.keys() {
                        let ahead = seq.distance_from(c.vr);
                        prop_assert!(ahead >= 1 && ahead < window);
                    }
                    prop_assert!(c.vr.distance_from(c.last_acked) < window);
                    for out in &effects.transmit {
                        prop_assert_eq!(out.header.choke(), c.choked());
                        prop_assert_eq!(out.header.circuit_index(), REMOTE.index);
                    }
                }
            }
        }
    }
}
