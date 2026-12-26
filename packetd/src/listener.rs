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

use urf::arngll::{Group, HamAddr, Protocol};
use urf::packet::link::{Mode, Port};
use urf::rose::codec::packet::Lci;
use urf::station;
use urf::{arngll, ax25, netrom, rose};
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Takes {
    Rest,
    Only(Listing),
    Families(BTreeSet<netrom::wire::ClientFamily>),
}

enum Wants {
    Rest,
    Only(u8),
    First(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listing {
    pub(crate) octets: BTreeSet<u8>,
    pub(crate) peers: Vec<station::Id>,
}

impl Takes {
    fn lists(&self, octet: u8) -> bool {
        match self {
            Self::Rest | Self::Families(_) => false,
            Self::Only(listing) => listing.octets.contains(&octet),
        }
    }

    fn carries(&self, family: netrom::wire::ClientFamily) -> bool {
        match self {
            Self::Rest | Self::Only(_) => false,
            Self::Families(families) => families.contains(&family),
        }
    }

    fn is_rest(&self) -> bool {
        matches!(self, Self::Rest)
    }

    fn expects(&self, caller: station::Id) -> bool {
        match self {
            Self::Rest | Self::Families(_) => false,
            Self::Only(listing) => listing.peers.contains(&caller),
        }
    }
}

impl From<Option<&ax25::wire::Listed>> for Takes {
    fn from(listed: Option<&ax25::wire::Listed>) -> Self {
        listed.map_or(Self::Rest, |listed| {
            Self::Only(Listing {
                octets: listed.pids.iter().map(u8::from).collect(),
                peers: listed.peers.clone(),
            })
        })
    }
}

pub(crate) enum Answer<S> {
    Up(Session),
    Held(Held<S>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotTaken {
    Refused,
    Dropped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Through {
    pub(crate) digipeater: station::Id,
    pub(crate) behind: Vec<station::Id>,
}

/// A call that arrived for a listener and is waiting to be taken.
pub(crate) enum Incoming {
    Held {
        key: LinkKey,
        mode: Option<Mode>,
        via: Vec<station::Id>,
        modulus: Modulus,
        held: Held<ax25::wire::Setting>,
        through: Option<Through>,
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
        rides_link: bool,
        pid: ax25::wire::ClientPid,
    },
    /// A NET/ROM circuit a node asked for, offered before it is
    /// accepted: taking it is accepting.
    Circuit {
        /// The node asking.
        node: station::Id,
        /// The operator at that node the circuit is for.
        user: station::Id,
        /// What was dialled: our node, or an application it advertises.
        dialled: station::Id,
        window: u8,
        through: LinkKey,
        /// The session's end of the circuit.
        held: Held<netrom::wire::Setting>,
    },
    /// A ROSE virtual call to this node's X.121 address, offered
    /// before it is accepted: taking it is accepting.
    Rose {
        /// What was dialled: this node's address.
        called: rose::Address,
        ax25: Option<station::Id>,
        /// The calling node's address.
        calling: rose::Address,
        /// The operator calling, from the facilities.
        user: Option<station::Id>,
        via: Vec<station::Id>,
        called_via: Vec<station::Id>,
        through: LinkKey,
        lci: Lci,
        random_number: Option<u16>,
        /// The session's end of the call.
        held: Held<urf::rose::wire::Setting>,
        user_data: urf::rose::wire::UserData,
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
            Self::Rose { called, ax25, .. } => Called::Rose { address: *called, ax25: *ax25 },
        }
    }

    fn called(&self) -> Called {
        match self {
            Self::Held { through: Some(through), .. } => Called::Digipeater(through.digipeater),
            _ => self.dialled(),
        }
    }

    /// The port a listener is matched on; none for a circuit above
    /// the links, which any listener of its kind answers.
    fn wants(&self) -> Wants {
        match self {
            Self::Link { pid, .. } if *pid != ax25::wire::ClientPid::TEXT => {
                Wants::Only((*pid).into())
            }
            Self::Rose { user_data, .. } => {
                user_data.first().map_or(Wants::Rest, |&first| Wants::First(first))
            }
            Self::Link { .. } | Self::Held { .. } | Self::Circuit { .. } => Wants::Rest,
        }
    }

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
    Packet(ax25::wire::Received),
    Datagram(netrom::wire::Received),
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
        ax25: Option<station::Id>,
    },
    Digipeater(station::Id),
}

impl Address {
    fn is_called(self, dialled: Called) -> bool {
        match (self, dialled) {
            (Self::Station(own), Called::Station(id))
            | (Self::Digipeater(own), Called::Digipeater(id)) => own == id,
            (Self::Callsign(own), Called::Station(id)) => own == id.callsign(),
            (Self::Rose { address: at, ax25: own }, Called::Rose { address, ax25 }) => {
                let answers_for = own.or(ax25);
                (at, answers_for) == (address, ax25)
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Called {
    Station(station::Id),
    Rose { address: rose::Address, ax25: Option<station::Id> },
    Digipeater(station::Id),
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
    takes: Takes,
    /// Calls waiting to be taken.
    waiting: Option<async_channel::Sender<Told<Arrival>>>,
}

struct Addressed {
    port: port::Num,
    address: HamAddr,
    groups: Vec<Group>,
    protocols: Option<BTreeSet<Protocol>>,
    packets: Option<async_channel::Sender<Told<arngll::wire::Received>>>,
}

impl Addressed {
    fn taking(
        &self,
        port: port::Num,
        destination: arngll::wire::Destination,
    ) -> Option<&async_channel::Sender<Told<arngll::wire::Received>>> {
        self.packets.as_ref().filter(|_| self.port == port && self.hears(destination))
    }

    fn tell(&self, packet: &arngll::wire::Received) {
        if let Some(packets) = &self.packets {
            let _ = packets.try_send(Told::Arrived(packet.clone()));
        }
    }

    fn lists(&self, protocol: Option<Protocol>) -> bool {
        match (&self.protocols, protocol) {
            (Some(listed), Some(protocol)) => listed.contains(&protocol),
            (Some(_), None) | (None, _) => false,
        }
    }

    fn hears(&self, destination: arngll::wire::Destination) -> bool {
        match destination {
            arngll::wire::Destination::Station(address) => self.address == address.ham_addr(),
            arngll::wire::Destination::AllStations => true,
            arngll::wire::Destination::Group(group) => self.groups.contains(&group),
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

    /// Register a listener, returning its id.
    pub(crate) fn bind(&self, kind: Kind, address: Address, ports: Ports, takes: Takes) -> Id {
        let id = self.next();
        let mut table = self.registered.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.insert(id, Registered { kind, address, ports, takes, waiting: None });
        id
    }

    pub(crate) fn listen(&self, id: Id) -> Option<Arrivals> {
        let mut table = self.registered.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        opened(&mut table.get_mut(&id)?.waiting)
    }

    pub(crate) fn bind_arngll(
        &self,
        port: port::Num,
        address: HamAddr,
        groups: Vec<Group>,
        protocols: Option<BTreeSet<Protocol>>,
    ) -> Id {
        let id = self.next();
        let mut table = self.addressed.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.insert(id, Addressed { port, address, groups, protocols, packets: None });
        id
    }

    pub(crate) fn regroup(&self, id: Id, groups: Vec<Group>) {
        let mut table = self.addressed.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(open) = table.get_mut(&id) {
            open.groups = groups;
        }
    }

    pub(crate) fn listen_arngll(&self, id: Id) -> Option<Arrivals<arngll::wire::Received>> {
        let mut table = self.addressed.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        opened(&mut table.get_mut(&id)?.packets)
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

    pub(crate) fn deliver(&self, packet: ax25::wire::Received, port: port::Num) {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let called = Called::Station(packet.destination);
        let at =
            |takes: &dyn Fn(&Takes) -> bool| taking(&table, Kind::Ax25, called, Some(port), takes);
        if let Ok(waiting) = listed_or_rest(&at, packet.pid) {
            let _ = waiting.try_send(Told::Arrived(Arrival::Packet(packet)));
        }
    }

    pub(crate) fn deliver_datagram(&self, datagram: netrom::wire::Received) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let called = Called::Station(datagram.destination);
        let family = datagram.family;
        let carries = |takes: &Takes| takes.carries(family);
        taking(&table, Kind::Netrom, called, None, &carries).is_ok_and(|waiting| {
            waiting.try_send(Told::Arrived(Arrival::Datagram(datagram))).is_ok()
        })
    }

    pub(crate) fn port_changed(&self, port: port::Num, now: &Port) {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        for listener in table.values().filter(|listener| listener.ports.answer_on(port)) {
            tell(listener.waiting.as_ref(), Told::PortChanged(now.clone()));
        }
        drop(table);
        let table = self.addressed.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        for open in table.values().filter(|open| open.port == port) {
            tell(open.packets.as_ref(), Told::PortChanged(now.clone()));
        }
    }

    pub(crate) fn answers_arngll(&self, port: port::Num, address: HamAddr) -> Result<(), NotTaken> {
        let table = self.addressed.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut bound = table.values().filter(|o| (o.port, o.address) == (port, address));
        let listening = bound.clone().any(|open| open.packets.is_some());
        match bound.next() {
            Some(_) if listening => Ok(()),
            Some(_) => Err(NotTaken::Dropped),
            None => Err(NotTaken::Refused),
        }
    }

    pub(crate) fn deliver_arngll(
        &self,
        aired: &arngll::wire::Received,
        listed: Option<&arngll::wire::Received>,
        port: port::Num,
    ) {
        let table = self.addressed.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let protocol = listed.and_then(|listed| listed.protocol);
        let (lists, none) = hearing(&table, port, aired.destination, protocol);
        deliver_heard(&lists, &none, listed.unwrap_or(aired), aired);
    }

    /// Whether anyone would answer an AX.25 call to `dialled` on
    /// `port`.
    ///
    /// Asked before a link is built, so that a call nobody serves is
    /// refused while refusing still costs nothing.
    pub(crate) fn answers(&self, dialled: station::Id, port: port::Num) -> Result<(), NotTaken> {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        taking(&table, Kind::Ax25, Called::Station(dialled), Some(port), &Takes::is_rest)
            .map(|_| ())
    }

    /// Whether any listener of `kind` holds `dialled` as an address
    /// this station answers at.
    ///
    /// Not "would this call be answered" but "is this one of ours".
    pub(crate) fn answers_at(&self, kind: Kind, dialled: Called) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.values().any(|l| l.matches(kind, dialled, None))
    }

    pub(crate) fn expects(
        &self,
        dialled: station::Id,
        port: port::Num,
        caller: station::Id,
    ) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let called = Called::Station(dialled);
        table.values().any(|l| l.matches(Kind::Ax25, called, Some(port)) && l.takes.expects(caller))
    }

    pub(crate) fn lists(
        &self,
        dialled: station::Id,
        port: port::Num,
        pid: ax25::wire::ClientPid,
    ) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let called = Called::Station(dialled);
        let port = (port != port::LOCAL).then_some(port);
        table.values().any(|l| l.matches(Kind::Ax25, called, port) && l.takes.lists(pid.into()))
    }

    pub(crate) fn takes_calls_at(&self, dialled: station::Id, caller: station::Id) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let called = Called::Station(dialled);
        table.values().any(|l| {
            l.matches(Kind::Ax25, called, None) && (l.takes.is_rest() || l.takes.expects(caller))
        })
    }

    pub(crate) fn listens_as_digipeater(&self, digipeater: station::Id, port: port::Num) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let called = Called::Digipeater(digipeater);
        taking(&table, Kind::Ax25, called, Some(port), &Takes::is_rest).is_ok()
    }

    pub(crate) fn listens_at(&self, kind: Kind, dialled: Called) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.values().any(|l| l.is_listening() && l.matches(kind, dialled, None))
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
        let at = |takes: &dyn Fn(&Takes) -> bool| {
            taking(&table, call.kind(), call.called(), call.matched_on(), takes)
        };
        let waiting = wanted(&call.wants(), &at)?;
        waiting.try_send(Told::Arrived(Arrival::Call(call))).map_err(|_| NotTaken::Refused)
    }
}

type Waiting<'t> = Result<&'t async_channel::Sender<Told<Arrival>>, NotTaken>;

fn listed_or_rest<'t, F>(at: &F, octet: u8) -> Waiting<'t>
where
    F: Fn(&dyn Fn(&Takes) -> bool) -> Waiting<'t>,
{
    match at(&|takes| takes.lists(octet)) {
        Err(NotTaken::Refused) => at(&Takes::is_rest),
        listed => listed,
    }
}

fn hearing(
    table: &BTreeMap<Id, Addressed>,
    port: port::Num,
    destination: arngll::wire::Destination,
    protocol: Option<Protocol>,
) -> (Vec<&Addressed>, Vec<&Addressed>) {
    table
        .values()
        .filter(|open| open.taking(port, destination).is_some())
        .filter(|open| open.protocols.is_none() || open.lists(protocol))
        .partition(|open| open.lists(protocol))
}

fn wanted<'t, F>(wants: &Wants, at: &F) -> Waiting<'t>
where
    F: Fn(&dyn Fn(&Takes) -> bool) -> Waiting<'t>,
{
    match *wants {
        Wants::Rest => at(&Takes::is_rest),
        Wants::Only(octet) => at(&|takes| takes.lists(octet)),
        Wants::First(octet) => at(&|takes| takes.lists(octet) || takes.is_rest()),
    }
}

fn deliver_heard(
    lists: &[&Addressed],
    none: &[&Addressed],
    listed: &arngll::wire::Received,
    aired: &arngll::wire::Received,
) {
    if matches!(aired.destination, arngll::wire::Destination::Station(_)) {
        return deliver_once(lists, none, listed, aired);
    }
    lists.iter().for_each(|open| open.tell(listed));
    none.iter().for_each(|open| open.tell(aired));
}

fn deliver_once(
    lists: &[&Addressed],
    none: &[&Addressed],
    listed: &arngll::wire::Received,
    aired: &arngll::wire::Received,
) {
    match (lists.first(), none.first()) {
        (Some(open), _) => open.tell(listed),
        (None, Some(open)) => open.tell(aired),
        (None, None) => {}
    }
}

fn tell<T>(queue: Option<&async_channel::Sender<Told<T>>>, told: Told<T>) {
    if let Some(queue) = queue {
        let _ = queue.try_send(told);
    }
}

fn opened<T>(queue: &mut Option<async_channel::Sender<Told<T>>>) -> Option<Arrivals<T>> {
    if queue.is_some() {
        return None;
    }
    let (waiting, arrivals) = async_channel::unbounded();
    *queue = Some(waiting);
    Some(Arrivals(arrivals))
}

fn taking<'t>(
    table: &'t BTreeMap<Id, Registered>,
    kind: Kind,
    dialled: Called,
    port: Option<port::Num>,
    takes: &dyn Fn(&Takes) -> bool,
) -> Result<&'t async_channel::Sender<Told<Arrival>>, NotTaken> {
    let bound = table.values().filter(|l| l.matches(kind, dialled, port) && takes(&l.takes));
    let first = bound
        .min_by_key(|l| (std::cmp::Reverse(l.specificity()), l.takes.is_rest(), !l.is_listening()));
    first.ok_or(NotTaken::Refused)?.waiting.as_ref().ok_or(NotTaken::Dropped)
}

impl Registered {
    fn is_listening(&self) -> bool {
        self.waiting.as_ref().is_some_and(|waiting| !waiting.is_closed())
    }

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
            Address::Station(_) | Address::Rose { ax25: Some(_), .. } | Address::Digipeater(_) => 1,
            Address::Callsign(_) | Address::Rose { ax25: None, .. } => 0,
        };
        (address, matches!(self.ports, Ports::Only(_)))
    }
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
