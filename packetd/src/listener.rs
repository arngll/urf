// SPDX-License-Identifier: ISC

//! Who answers an incoming call.
//!
//! packetd speaks the protocols; it does not decide what a connection
//! means.  The session daemon says which callsigns it serves by
//! registering listeners here, and a call to a callsign nobody is
//! listening for is refused rather than answered by a node with
//! nothing to say.  That decision belongs on this side: a filter on
//! the far side would mean answering callers nobody serves, and the
//! peer would have been told the connection succeeded before anyone
//! knew whether it could.
//!
//! The switch consults this table and offers answered calls into it;
//! the session server registers listeners and takes calls from them,
//! one `Accept` at a time.  A call waits in its listener's `Calls`
//! until an `Accept` takes it, and an `Accept` that is given up on
//! takes nothing: the call stays for the next.
//!
//! Design: `docs/packetd/design/packet-api.md`, and
//! [ax25-netrom-architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::sync::Arc;

use urf::types::arngll::HamAddr;
use urf::types::rose;
use urf::types::station;
use urf::wire::link::{Mode, Port};
use urf::wire::{arngll, ax25, netrom};
use urf_protocol::ax25::Modulus;

use crate::port;
use crate::served::Held;
use crate::session::Session;
use crate::sync::{AtomicU64, RwLock};

/// Names one registered listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Id(pub(crate) u64);

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "listener {}", self.0)
    }
}

/// The protocol a listener answers, and a circuit is spoken over.
/// ARNGLL is not here: it has no connected mode, and is spoken through
/// datagrams alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Ax25,
    Netrom,
    Inp3,
    Rose,
}

impl Kind {
    fn serves(self, other: Self) -> bool {
        let netrom = |kind| matches!(kind, Self::Netrom | Self::Inp3);
        self == other || (netrom(self) && netrom(other))
    }
}

pub(crate) enum Answer<S> {
    Up(Session),
    Held(Held<S>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotTaken;

/// A call that arrived for a listener and is waiting to be taken.
#[cfg_attr(not(test), expect(dead_code))]
pub(crate) enum Incoming {
    Held {
        key: (station::Id, station::Id),
        port: port::Num,
        mode: Option<Mode>,
        via: Vec<station::Id>,
        modulus: Modulus,
        held: Held<ax25::Setting>,
    },
    /// An AX.25 link a peer opened, offered when its first text frame
    /// arrived.
    Link {
        /// The link, as the switch keys it: (remote, local).  The
        /// local half is what the caller dialled, which is not always
        /// the listener's own address: a wildcard listener answers
        /// whatever is called, and the session daemon resolves the
        /// service from it.
        key: (station::Id, station::Id),
        /// The port it arrived on.
        port: port::Num,
        mode: Option<Mode>,
        via: Vec<station::Id>,
        modulus: Modulus,
        /// The session's end of the link, already connected.
        session: Session,
        on_layer3_link: bool,
    },
    /// A NET/ROM circuit a node asked for, offered before it is
    /// accepted: taking it is accepting.
    Circuit {
        /// The port its frames arrived on.
        port: port::Num,
        /// The node asking.
        node: station::Id,
        /// The operator at that node the circuit is for.
        user: station::Id,
        /// What was dialled: our node, or an application it advertises.
        dialled: station::Id,
        window: u8,
        neighbor: station::Id,
        /// Whether the route to the node is INP3's word, which is what
        /// an INP3 listener answers.
        by_inp3: bool,
        /// The session's end of the circuit.
        held: Held<netrom::Setting>,
    },
    /// A ROSE virtual call to this node's X.121 address, offered
    /// before it is accepted: taking it is accepting.
    Rose {
        /// The port its packets arrived on.
        port: port::Num,
        /// What was dialled: this node's address.
        called: rose::Address,
        callsign: station::Id,
        /// The calling node's address.
        calling: rose::Address,
        /// The operator calling, from the facilities.
        user: station::Id,
        via: Vec<station::Id>,
        neighbor: station::Id,
        /// The session's end of the call.
        held: Held<urf::wire::rose::Setting>,
    },
}

/// Who a call is between, however it arrived.
///
/// Every transport parses its own wire identity into this at the
/// boundary, so nothing above has to match on which one it was.  The
/// question this answers used to be answered by a match per variant
/// in the session server, which is where a field goes missing from
/// one arm and not the others (ukza-6tc, ukza-rap).
pub(crate) struct Taken {
    /// What it arrived over.
    pub(crate) protocol: Kind,
    /// The distant end.
    pub(crate) remote: Address,
    /// This end: what the caller dialled, which is not always the
    /// listener's own address.
    pub(crate) local: Address,
    /// The operator behind the circuit, where the protocol names one
    /// apart from its addresses.  `None` on an AX.25 link, whose
    /// remote is the operator.
    pub(crate) user: Option<station::Id>,
    pub(crate) called: Option<station::Id>,
    pub(crate) on_layer3_link: bool,
    /// The session's end of it.
    pub(crate) session: Answer<()>,
}

impl Incoming {
    /// The kind of listener that answers this call, and the other
    /// kind that serves it when none of the first does.  INP3 is
    /// routing, not transport: a circuit is served by an INP3 listener
    /// or a NET/ROM one, those of the route's own word first.
    fn kinds(&self) -> (Kind, Option<Kind>) {
        match self {
            Self::Link { .. } | Self::Held { .. } => (Kind::Ax25, None),
            Self::Circuit { by_inp3: true, .. } => (Kind::Inp3, Some(Kind::Netrom)),
            Self::Circuit { by_inp3: false, .. } => (Kind::Netrom, Some(Kind::Inp3)),
            Self::Rose { .. } => (Kind::Rose, None),
        }
    }

    /// Who this call is between, and the session that serves it.
    pub(crate) fn taken(self) -> Taken {
        let protocol = self.kinds().0;
        match self {
            Self::Held { key, held, .. } => Taken {
                protocol,
                remote: Address::Station(key.0),
                local: Address::Station(key.1),
                user: None,
                called: None,
                on_layer3_link: false,
                session: Answer::Held(held.without_settings()),
            },
            Self::Link { key, session, on_layer3_link, .. } => Taken {
                protocol,
                remote: Address::Station(key.0),
                local: Address::Station(key.1),
                user: None,
                called: None,
                on_layer3_link,
                session: Answer::Up(session),
            },
            // The remote is the node that asked, and what it dialled
            // is ours.
            Self::Circuit { node, user, dialled, held, .. } => Taken {
                protocol,
                remote: Address::Station(node),
                local: Address::Station(dialled),
                user: Some(user),
                called: None,
                on_layer3_link: false,
                session: Answer::Held(held.without_settings()),
            },
            // A ROSE call: the calling node is the remote, what it
            // dialled is ours, and the operator is from the
            // facilities.
            Self::Rose { called, callsign, calling, user, held, .. } => Taken {
                protocol,
                remote: Address::X121(calling),
                local: Address::X121(called),
                user: Some(user),
                called: Some(callsign),
                on_layer3_link: false,
                session: Answer::Held(held.without_settings()),
            },
        }
    }

    /// The address the caller dialled.
    fn dialled(&self) -> Called {
        match self {
            Self::Link { key, .. } | Self::Held { key, .. } => Called::Station(key.1),
            Self::Circuit { dialled, .. } => Called::Station(*dialled),
            Self::Rose { called, callsign, .. } => {
                Called::Rose { address: *called, callsign: *callsign }
            }
        }
    }

    /// The port a listener is matched on; none for a circuit above
    /// the links, which any listener of its kind answers.
    fn matched_on(&self) -> Option<port::Num> {
        match self {
            Self::Link { port, .. } | Self::Held { port, .. } => {
                (*port != port::LOCAL).then_some(*port)
            }
            Self::Circuit { .. } | Self::Rose { .. } => None,
        }
    }

    /// The port it arrived on.  Every call packetd takes came over a
    /// link, so every one of them has one.
    pub(crate) fn arrived_on(&self) -> port::Num {
        match self {
            Self::Link { port, .. }
            | Self::Held { port, .. }
            | Self::Circuit { port, .. }
            | Self::Rose { port, .. } => *port,
        }
    }
}

/// Where a listener's calls wait to be taken.
///
/// Shared by every `Accept` outstanding on the listener.  Taking is
/// cancel-safe: an `Accept` given up on while it waits leaves the next
/// call where it was, for the next `Accept`.  The queue is async on
/// the taking side because that is where the waiting happens; the
/// switch, on its threads, only ever offers without waiting.
#[derive(Clone)]
pub(crate) struct Calls(async_channel::Receiver<Incoming>);

impl Calls {
    /// Wait for the next call.  `None` once the listener is gone.
    pub(crate) async fn take(&self) -> Option<Incoming> {
        self.0.recv().await.ok()
    }

    pub(crate) fn close(&self) {
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }

    /// How many calls are waiting.
    pub(crate) fn waiting(&self) -> usize {
        self.0.len()
    }
}

#[cfg_attr(not(test), expect(dead_code))]
pub(crate) enum Arrival {
    Call(Incoming),
    Packet(ax25::Received),
}

#[cfg_attr(not(test), expect(dead_code))]
pub(crate) enum Told<T> {
    Arrived(T),
    PortChanged(Port),
}

pub(crate) struct Arrivals<T = Arrival>(async_channel::Receiver<Told<T>>);

#[cfg_attr(not(test), expect(dead_code))]
impl<T> Arrivals<T> {
    pub(crate) async fn take(&self) -> Option<Told<T>> {
        self.0.recv().await.ok()
    }

    pub(crate) fn close(&self) {
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }
}

enum Waiting {
    Calls(async_channel::Sender<Incoming>),
    Arrivals(async_channel::Sender<Told<Arrival>>),
}

impl Waiting {
    fn is_closed(&self) -> bool {
        match self {
            Self::Calls(calls) => calls.is_closed(),
            Self::Arrivals(arrivals) => arrivals.is_closed(),
        }
    }

    fn offer(&self, call: Incoming) -> Result<(), NotTaken> {
        match self {
            Self::Calls(calls) => calls.try_send(call).map_err(|_| NotTaken),
            Self::Arrivals(arrivals) => {
                arrivals.try_send(Told::Arrived(Arrival::Call(call))).map_err(|_| NotTaken)
            }
        }
    }
}

/// An address a listener answers, or a circuit's end.
#[cfg_attr(not(test), expect(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Address {
    /// One callsign.
    Station(station::Id),
    Callsign(station::Callsign),
    /// One X.121 address (ROSE).
    X121(rose::Address),
    Rose {
        address: rose::Address,
        callsign: station::Id,
    },
    /// Whatever is dialled: how a station that serves everything says
    /// so once instead of enumerating.
    Any,
}

impl Address {
    /// Whether a listener with this address answers `dialled`.
    fn answers(self, dialled: Called) -> bool {
        matches!(self, Self::Any) || self.is_called(dialled)
    }

    fn is_called(self, dialled: Called) -> bool {
        match (self, dialled) {
            (Self::Station(own), Called::Station(id)) => own == id,
            (Self::Callsign(own), Called::Station(id)) => own == id.callsign(),
            (Self::X121(own), Called::Rose { address, .. }) => own == address,
            (Self::Rose { address: at, callsign: own }, Called::Rose { address, callsign }) => {
                (at, own) == (address, callsign)
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Called {
    Station(station::Id),
    Rose { address: rose::Address, callsign: station::Id },
}

/// The ports a listener answers on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ports {
    /// Every port the engine has.
    Every,
    /// Only these.
    Only(BTreeSet<port::Num>),
}

impl Ports {
    /// `Only` the ports named, or `Every` when none are.
    pub(crate) fn named(ports: impl IntoIterator<Item = port::Num>) -> Self {
        let set: BTreeSet<port::Num> = ports.into_iter().collect();
        if set.is_empty() { Self::Every } else { Self::Only(set) }
    }

    pub(crate) fn answer_on(&self, port: port::Num) -> bool {
        match self {
            Self::Every => true,
            Self::Only(set) => set.contains(&port),
        }
    }
}

/// What a listener answers, and where its calls queue up.
struct Registered {
    kind: Kind,
    address: Address,
    ports: Ports,
    /// Calls waiting to be taken.
    waiting: Waiting,
}

struct Addressed {
    port: port::Num,
    address: HamAddr,
    packets: async_channel::Sender<Told<arngll::Received>>,
}

/// Every listener the session daemon has registered.
///
/// Read on every inbound connection request and written only when the
/// daemon registers or drops a listener, so the lock is read-heavy in
/// exactly the way [`crate::switch::Handle`]'s link table is.
#[derive(Clone, Default)]
pub(crate) struct Listeners {
    registered: Arc<RwLock<BTreeMap<Id, Registered>>>,
    addressed: Arc<RwLock<BTreeMap<Id, Addressed>>>,
    next: Arc<AtomicU64>,
}

impl Listeners {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Register a listener, returning its id and the queue its calls
    /// arrive on.
    pub(crate) fn register(
        &self,
        kind: Kind,
        address: Address,
        ports: Ports,
        backlog: NonZeroUsize,
    ) -> (Id, Calls) {
        let (waiting, calls) = async_channel::bounded(backlog.get());
        (self.insert(kind, address, ports, Waiting::Calls(waiting)), Calls(calls))
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn open(&self, kind: Kind, address: Address, ports: Ports) -> (Id, Arrivals) {
        let (waiting, arrivals) = async_channel::unbounded();
        (self.insert(kind, address, ports, Waiting::Arrivals(waiting)), Arrivals(arrivals))
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn open_arngll(
        &self,
        port: port::Num,
        address: HamAddr,
    ) -> (Id, Arrivals<arngll::Received>) {
        let (packets, arrivals) = async_channel::unbounded();
        let id = self.next();
        let mut table = self.addressed.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.insert(id, Addressed { port, address, packets });
        (id, Arrivals(arrivals))
    }

    fn next(&self) -> Id {
        Id(self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }

    fn insert(&self, kind: Kind, address: Address, ports: Ports, waiting: Waiting) -> Id {
        let id = self.next();
        let mut table = self.registered.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.insert(id, Registered { kind, address, ports, waiting });
        id
    }

    /// Drop a listener.  Calls already taken are unaffected; calls
    /// still waiting are refused when their queue is dropped.
    pub(crate) fn remove(&self, id: Id) -> bool {
        let mut addressed =
            self.addressed.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut table = self.registered.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        addressed.remove(&id).is_some() || table.remove(&id).is_some()
    }

    pub(crate) fn deliver(&self, packet: ax25::Received, port: port::Num) {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let called = Called::Station(packet.destination);
        let open = table.values().filter_map(|listener| match &listener.waiting {
            Waiting::Arrivals(arrivals) if listener.matches(Kind::Ax25, called, Some(port)) => {
                Some((listener.specificity(), arrivals))
            }
            Waiting::Arrivals(_) | Waiting::Calls(_) => None,
        });
        if let Some((_, arrivals)) = open.min_by_key(|(says, _)| std::cmp::Reverse(*says)) {
            let _ = arrivals.try_send(Told::Arrived(Arrival::Packet(packet)));
        }
    }

    pub(crate) fn port_changed(&self, port: port::Num, now: &Port) {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        for listener in table.values().filter(|listener| listener.ports.answer_on(port)) {
            if let Waiting::Arrivals(arrivals) = &listener.waiting {
                let _ = arrivals.try_send(Told::PortChanged(now.clone()));
            }
        }
        drop(table);
        let table = self.addressed.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        for open in table.values().filter(|open| open.port == port) {
            let _ = open.packets.try_send(Told::PortChanged(now.clone()));
        }
    }

    pub(crate) fn is_arngll(&self, port: port::Num, address: HamAddr) -> bool {
        let table = self.addressed.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.values().any(|open| (open.port, open.address) == (port, address))
    }

    pub(crate) fn deliver_arngll(&self, packet: &arngll::Received, port: port::Num) {
        let table = self.addressed.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let destination = packet.destination.ham_addr();
        let mut on_port = table.values().filter(|open| open.port == port);
        if destination.is_unicast() {
            if let Some(open) = on_port.find(|open| open.address == destination) {
                let _ = open.packets.try_send(Told::Arrived(packet.clone()));
            }
            return;
        }
        for open in on_port {
            let _ = open.packets.try_send(Told::Arrived(packet.clone()));
        }
    }

    /// Whether anyone would answer an AX.25 call to `dialled` on
    /// `port`.
    ///
    /// Asked before a link is built, so that a call nobody serves is
    /// refused while refusing still costs nothing.
    pub(crate) fn answers(&self, dialled: station::Id, port: port::Num) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.values().any(|l| l.matches(Kind::Ax25, Called::Station(dialled), Some(port)))
    }

    /// Whether any listener of `kind` holds `dialled` as an address
    /// this station answers at.
    ///
    /// Not "would this call be answered" but "is this one of ours", so
    /// a listener that answers whatever is dialled does not make every
    /// address ours: it says what the station serves, not what it is
    /// called.  Only a listener naming the address counts.
    pub(crate) fn answers_at(&self, kind: Kind, dialled: Called) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.values().any(|l| l.kind.serves(kind) && l.address.is_called(dialled))
    }

    /// Hand a connected call to whoever is listening for it.
    ///
    /// The listeners of the call's own kind are asked before those of
    /// the other kind that serves it, and within a kind the most
    /// specific is offered it: one that names the address before one that
    /// answers anything, and one that names the port before one on
    /// every port, so a wildcard never shadows a service registered
    /// for one callsign.  Says so when nobody is
    /// listening or the listener has a full
    /// backlog, so the caller can refuse it rather than leave the peer
    /// connected to nothing.
    pub(crate) fn offer(&self, call: Incoming) -> Result<(), NotTaken> {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (first, then) = call.kinds();
        let most_specific = |kind: Kind| {
            table
                .values()
                .filter(|l| !l.waiting.is_closed())
                .filter(|l| l.matches(kind, call.dialled(), call.matched_on()))
                .min_by_key(|l| std::cmp::Reverse(l.specificity()))
        };
        let Some(listener) = most_specific(first).or_else(|| then.and_then(most_specific)) else {
            return Err(NotTaken);
        };
        listener.waiting.offer(call)
    }
}

impl Registered {
    /// Whether this listener answers a call of `kind` to `dialled` on
    /// `port`.
    fn matches(&self, kind: Kind, dialled: Called, port: Option<port::Num>) -> bool {
        self.kind == kind
            && self.address.answers(dialled)
            && port.is_none_or(|port| self.ports.answer_on(port))
    }

    /// How much this listener says: a named address counts for more
    /// than named ports, and either for more than neither.
    fn specificity(&self) -> (u8, bool) {
        let address = match self.address {
            Address::Station(_) | Address::Rose { .. } => 2,
            Address::Callsign(_) | Address::X121(_) => 1,
            Address::Any => 0,
        };
        (address, matches!(self.ports, Ports::Only(_)))
    }
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
