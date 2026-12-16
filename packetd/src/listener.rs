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
//! the session server registers listeners and takes calls from them.
//!
//! Design: `docs/packetd/design/packet-api.md`, and
//! [ax25-netrom-architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use urf::types::arngll::{Group, HamAddr};
use urf::types::rose;
use urf::types::station;
use urf::wire::link::{Mode, Port};
use urf::wire::{arngll, ax25, netrom};
use urf_protocol::ax25::Modulus;

use crate::port;
use crate::served::Held;
use crate::session::Session;
use crate::switch::LinkKey;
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
    Rose,
}

pub(crate) enum Answer<S> {
    Up(Session),
    Held(Held<S>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotTaken;

/// A call that arrived for a listener and is waiting to be taken.
pub(crate) enum Incoming {
    Held {
        key: LinkKey,
        mode: Option<Mode>,
        via: Vec<station::Id>,
        modulus: Modulus,
        held: Held<ax25::Setting>,
    },
    /// An AX.25 link a peer opened, offered when its first text frame
    /// arrived.
    Link {
        /// The link, as the switch keys it.  The
        /// local half is what the caller dialled, which is not always
        /// the listener's own address: one that leaves the SSID open
        /// answers every SSID, and the session daemon resolves the
        /// service from it.
        key: LinkKey,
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

impl Incoming {
    fn kind(&self) -> Kind {
        match self {
            Self::Link { .. } | Self::Held { .. } => Kind::Ax25,
            Self::Circuit { .. } => Kind::Netrom,
            Self::Rose { .. } => Kind::Rose,
        }
    }

    /// The address the caller dialled.
    fn dialled(&self) -> Called {
        match self {
            Self::Link { key, .. } | Self::Held { key, .. } => Called::Station(key.local),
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
            Self::Link { key, .. } | Self::Held { key, .. } => {
                (key.port != port::LOCAL).then_some(key.port)
            }
            Self::Circuit { .. } | Self::Rose { .. } => None,
        }
    }
}

pub(crate) enum Arrival {
    Call(Incoming),
    Packet(ax25::Received),
}

pub(crate) enum Told<T> {
    Arrived(T),
    PortChanged(Port),
}

pub(crate) struct Arrivals<T = Arrival>(async_channel::Receiver<Told<T>>);

impl<T> Arrivals<T> {
    pub(crate) async fn take(&self) -> Option<Told<T>> {
        self.0.recv().await.ok()
    }

    pub(crate) fn close(&self) {
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }
}

/// An address a listener answers, or a circuit's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Address {
    /// One callsign.
    Station(station::Id),
    Callsign(station::Callsign),
    Rose {
        address: rose::Address,
        callsign: station::Id,
    },
}

impl Address {
    fn is_called(self, dialled: Called) -> bool {
        match (self, dialled) {
            (Self::Station(own), Called::Station(id)) => own == id,
            (Self::Callsign(own), Called::Station(id)) => own == id.callsign(),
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
    /// Every port packetd has.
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
    waiting: async_channel::Sender<Told<Arrival>>,
}

struct Addressed {
    port: port::Num,
    address: HamAddr,
    groups: Vec<Group>,
    packets: async_channel::Sender<Told<arngll::Received>>,
}

impl Addressed {
    fn hears(&self, destination: arngll::Destination) -> bool {
        match destination {
            arngll::Destination::Station(address) => self.address == address.ham_addr(),
            arngll::Destination::AllStations => true,
            arngll::Destination::Group(group) => self.groups.contains(&group),
        }
    }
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
    pub(crate) fn open(&self, kind: Kind, address: Address, ports: Ports) -> (Id, Arrivals) {
        let (waiting, arrivals) = async_channel::unbounded();
        let id = self.next();
        let mut table = self.registered.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.insert(id, Registered { kind, address, ports, waiting });
        (id, Arrivals(arrivals))
    }

    pub(crate) fn open_arngll(
        &self,
        port: port::Num,
        address: HamAddr,
        groups: Vec<Group>,
    ) -> (Id, Arrivals<arngll::Received>) {
        let (packets, arrivals) = async_channel::unbounded();
        let id = self.next();
        let mut table = self.addressed.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.insert(id, Addressed { port, address, groups, packets });
        (id, Arrivals(arrivals))
    }

    fn next(&self) -> Id {
        Id(self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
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
        let most_specific = table
            .values()
            .filter(|listener| listener.matches(Kind::Ax25, called, Some(port)))
            .min_by_key(|listener| std::cmp::Reverse(listener.specificity()));
        if let Some(listener) = most_specific {
            let _ = listener.waiting.try_send(Told::Arrived(Arrival::Packet(packet)));
        }
    }

    pub(crate) fn port_changed(&self, port: port::Num, now: &Port) {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        for listener in table.values().filter(|listener| listener.ports.answer_on(port)) {
            let _ = listener.waiting.try_send(Told::PortChanged(now.clone()));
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
        let hearing = table.values().filter(|o| o.port == port && o.hears(packet.destination));
        let most = match packet.destination {
            arngll::Destination::Station(_) => 1,
            arngll::Destination::AllStations | arngll::Destination::Group(_) => usize::MAX,
        };
        for open in hearing.take(most) {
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
    /// Not "would this call be answered" but "is this one of ours".
    pub(crate) fn answers_at(&self, kind: Kind, dialled: Called) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.values().any(|l| l.kind == kind && l.address.is_called(dialled))
    }

    /// Hand a connected call to whoever is listening for it.
    ///
    /// The most specific is offered it: one that names the SSID before
    /// one that leaves it open, and one that names the port before one
    /// on every port, so an open SSID never shadows a service registered
    /// for one callsign.  Says so when nobody is
    /// listening, so the caller can refuse it rather than leave the peer
    /// connected to nothing.
    pub(crate) fn offer(&self, call: Incoming) -> Result<(), NotTaken> {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let listener = table
            .values()
            .filter(|l| !l.waiting.is_closed())
            .filter(|l| l.matches(call.kind(), call.dialled(), call.matched_on()))
            .min_by_key(|l| std::cmp::Reverse(l.specificity()))
            .ok_or(NotTaken)?;
        listener.waiting.try_send(Told::Arrived(Arrival::Call(call))).map_err(|_| NotTaken)
    }
}

impl Registered {
    /// Whether this listener answers a call of `kind` to `dialled` on
    /// `port`.
    fn matches(&self, kind: Kind, dialled: Called, port: Option<port::Num>) -> bool {
        self.kind == kind
            && self.address.is_called(dialled)
            && port.is_none_or(|port| self.ports.answer_on(port))
    }

    /// How much this listener says: a named address counts for more
    /// than named ports, and either for more than neither.
    fn specificity(&self) -> (u8, bool) {
        let address = match self.address {
            Address::Station(_) | Address::Rose { .. } => 1,
            Address::Callsign(_) => 0,
        };
        (address, matches!(self.ports, Ports::Only(_)))
    }
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
