// SPDX-License-Identifier: ISC

//! The NET/ROM routing table describes the reachable nodes:
//! * who our immediate neighbors are,
//! * which nodes are reachable through them,
//! * a quality metric describing the reliability of the route.
//!
//! The table is populated with data from `NODES` broadcasts.
//! A neighbor's own quality is that of the port we reach it through,
//! unless configured, and is derated when the link to it is lost.
//! The quality of a route learned from a neighbor is defined as
//! `(neighbor * advertised + 128) / 256`, so that quality decays with every
//! hop.  The three best routes are kept for each destination.
//!
//! Routes are dropped with age: if a route is not refreshed within
//! `obsolescence_init` broadcast intervals, it is dropped.
//!
//! If removing routes leaves a destination unreachable, it is forgotten
//! unless the operator locked it or a circuit is up to it.
//!
//! The arithmetic for route quality measurement matches LinBPQ's logic:
//! 255 is the maximum quality allowed, but is used only for a node's own
//! applications.  Learned routes are capped: an indirect route
//! advertised with quality 255 is clamped to 254.  Where a port normalizes,
//! a route is rescaled by what the other end thinks of its link to us,
//! learned from its entry for our own callsign and raised by the best
//! indirect quality it reports.  A route whose next hop is us is a loop,
//! and is a withdrawal.
//!
//! A node's applications are IDs it answers to itself: each is
//! advertised as a destination reached through the node, at the
//! quality the node chose for it (255 is how LinBPQ says "mine").
//!
//! INP3 routes live beside the NET/ROM ones: a destination keeps up
//! to three by target time and hops, learned from RIFs off neighbors
//! whose interlink is measured, the receiver adding its own transport
//! time to what it hears (as LinBPQ from BPQ32003 on and XRouter do).
//! An INP3 route beats a NET/ROM route to the same node.  A route is
//! never told to the neighbor it came from (LinBPQ's split horizon;
//! the spec allows it in place of poison reverse), nor to a neighbor
//! whose own limits it exceeds.
//!
//! The table is sans-IO and generic over the daemon's port key, `P`:
//! it needs to tell one port from another, and nothing more.

mod aliases;
mod telling;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::num::{NonZeroU8, NonZeroUsize};
use std::time::Duration;

use urf::netrom::codec::frame::Frame;
use urf::netrom::codec::nodes::{Nodes, NodesEntry};
use urf::netrom::routing::{Obsolescence, Quality};
use urf::netrom::{Addresses, Alias};
use urf::station;

use super::inp3::{Metric, Rif, RipOption};
use aliases::{Aliases, Heard};
use telling::Told;
pub use telling::{News, Scope};

/// Routes kept per destination, NET/ROM and INP3 each.
pub(crate) const ROUTES_PER_DESTINATION: usize = 3;

const LEAST_TRANSPORT: Duration = Duration::from_millis(10);

// ---------------------------------------------------------------------------
// Neighbors, routes, destinations
// ---------------------------------------------------------------------------

/// A neighbor's name: a station, on a port.  The same station on two
/// ports is two neighbors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Via<P> {
    /// The station.
    pub id: station::Id,
    /// The port.
    pub port: P,
}

/// A directly reachable node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbor<P> {
    /// Its name.
    pub via: Via<P>,
    /// Our quality to it: the port's, unless configured, and derated
    /// when a link to it is lost.
    pub quality: Quality,
    /// Configured: never aged out, never derated.
    pub locked: bool,
    /// What the other end thinks its link to us is worth, for
    /// normalizing what it advertises.
    pub other_end: OtherEnd,
    pub inp3: Option<Interlink>,
}

impl<P> Neighbor<P> {
    pub fn peer(&self) -> Option<Peer> {
        self.inp3.as_ref().map(|interlink| interlink.peer)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interlink {
    peer: Peer,
    told: Option<Told>,
}

/// What the other end of a neighbor's link thinks it is worth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OtherEnd {
    /// Nothing heard of it yet.
    #[default]
    Unknown,
    /// The best it has advertised through us so far.
    Seen(Quality),
    /// Its own entry for our callsign, taken once so that a reload
    /// learns the current value; raised after by what it advertises.
    Learned(Option<Quality>),
}

impl OtherEnd {
    /// The quality, where one is known.
    pub fn quality(self) -> Option<Quality> {
        match self {
            Self::Unknown => None,
            Self::Seen(quality) => Some(quality),
            Self::Learned(quality) => quality,
        }
    }

    /// The other end's own word, taken once.
    fn learn(&mut self, quality: Option<Quality>) {
        if !matches!(self, Self::Learned(_)) {
            *self = Self::Learned(quality);
        }
    }

    /// Something it advertised through us: the value rises to meet
    /// it, whatever state it is in.
    fn raise(&mut self, advertised: Quality) {
        if self.quality() < Some(advertised) {
            *self = match self {
                Self::Learned(_) => Self::Learned(Some(advertised)),
                Self::Unknown | Self::Seen(_) => Self::Seen(advertised),
            };
        }
    }
}

/// What is known of a neighbor over a measured INP3 interlink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    /// Our transport time to it: half the smoothed round trip, added
    /// to every target time heard from it.
    transport: Duration,
    /// The most hops it takes, when it said.
    pub max_hops: Option<u8>,
    /// The slowest route it takes, when it said.
    pub max_time: Option<Duration>,
}

impl Peer {
    pub fn new(transport: Duration, max_hops: Option<u8>, max_time: Option<Duration>) -> Self {
        Self { transport: transport.max(LEAST_TRANSPORT), max_hops, max_time }
    }

    pub fn transport(&self) -> Duration {
        self.transport
    }
}

/// A way to a destination by measured time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inp3Route<P> {
    /// The neighbor it goes through.
    pub via: Via<P>,
    /// Routers between us and the node, this neighbor included, and
    /// our target time: what the neighbor said plus our transport
    /// time to it.
    pub metric: Metric,
}

/// The NET/ROM quality an INP3 route is worth, for a NODES broadcast
/// and for those who think in quality: LinBPQ's inp3_tt2qual.
pub fn inp3_quality(metric: Metric) -> Option<Quality> {
    let Metric::Reachable { time, hops } = metric else {
        return None;
    };
    let fifths_of_a_second = u16::try_from(time.duration().as_millis() / 200).unwrap_or(u16::MAX);
    let by_time = 254u16.saturating_sub(fifths_of_a_second);
    let by_hops = 254u16.saturating_sub(u16::from(hops.get()));
    Quality::new(u8::try_from(by_time.min(by_hops)).unwrap_or(u8::MAX))
}

/// The way to a node: which neighbor, and by which protocol's word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hop<P> {
    /// An INP3 route, which beats a NET/ROM one.
    Inp3(Inp3Route<P>),
    /// A NET/ROM route, by quality.
    Netrom(Route<P>),
}

impl<P: Copy> Hop<P> {
    fn rank(&self) -> impl Ord + use<P> {
        match self {
            Self::Inp3(r) => (0, Some(r.metric), Reverse(Quality::MIN)),
            Self::Netrom(r) => (1, None, Reverse(r.quality)),
        }
    }

    /// The neighbor it goes through.
    pub fn via(&self) -> Via<P> {
        match self {
            Self::Inp3(r) => r.via,
            Self::Netrom(r) => r.via,
        }
    }
}

/// A way to a destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route<P> {
    /// The neighbor it goes through.
    pub via: Via<P>,
    /// How good the route is.
    pub quality: Quality,
    pub obsolescence: Obsolescence,
}

impl<P> Route<P> {
    fn is_locked(&self) -> bool {
        self.obsolescence == Obsolescence::Locked
    }
}

/// A node we know a way to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination<P> {
    /// The node's callsign.
    pub id: station::Id,
    aliases: Aliases,
    /// Configured: never evicted, and not learned about from NODES.
    pub locked: bool,
    /// The router says it is in use (a circuit, or frames waiting), so
    /// it is kept with no routes and never evicted.
    pub active: bool,
    /// Best first, at most [`ROUTES_PER_DESTINATION`].
    routes: Vec<Route<P>>,
    /// INP3 routes, fastest first, at most [`ROUTES_PER_DESTINATION`].
    inp3: Vec<Inp3Route<P>>,
    /// The primary route's optional fields, kept as received for
    /// propagation.
    options: Vec<RipOption>,
}

impl<P: Copy + Ord + fmt::Debug> Destination<P> {
    /// Whether the table keeps this destination: while any route
    /// reaches it, a circuit is up to it, or the operator locked it.
    fn is_kept(&self) -> bool {
        !self.routes.is_empty() || !self.inp3.is_empty() || self.active || self.locked
    }

    fn keep_only_what_is_configured(&mut self) {
        *self = Self {
            locked: self.locked,
            routes: self.routes.iter().filter(|route| route.is_locked()).copied().collect(),
            ..Self::new(self.id)
        };
    }

    fn new(id: station::Id) -> Self {
        Self {
            id,
            aliases: Aliases::default(),
            locked: false,
            active: false,
            routes: Vec::new(),
            inp3: Vec::new(),
            options: Vec::new(),
        }
    }

    pub fn aliases(&self) -> impl Iterator<Item = Alias> + '_ {
        self.aliases.iter()
    }

    fn is_called(&self, alias: Alias) -> bool {
        self.aliases().any(|known| known == alias)
    }

    fn believes(&self, from: Via<P>) -> bool {
        self.aliases.is_empty() || self.hop().is_some_and(|hop| hop.via() == from)
    }

    fn called(&mut self, alias: Alias, heard: Heard) {
        self.aliases.hear(alias, heard);
    }

    /// The routes, best first.
    pub fn routes(&self) -> &[Route<P>] {
        &self.routes
    }

    /// The INP3 routes, fastest first.
    pub fn inp3_routes(&self) -> &[Inp3Route<P>] {
        &self.inp3
    }

    fn neighbors(&self) -> impl Iterator<Item = Via<P>> + '_ {
        let netrom = self.routes.iter().map(|r| r.via);
        netrom.chain(self.inp3.iter().map(|r| r.via))
    }

    /// The fastest INP3 route.
    pub fn best_inp3(&self) -> Option<&Inp3Route<P>> {
        self.inp3.first()
    }

    /// The way there: INP3's word before NET/ROM's.
    pub fn hop(&self) -> Option<Hop<P>> {
        self.best_inp3().map(|r| Hop::Inp3(*r)).or_else(|| self.best().map(|r| Hop::Netrom(*r)))
    }

    fn hop_through(&self, via: Via<P>) -> Option<Hop<P>> {
        let inp3 = self.inp3.iter().find(|r| r.via == via);
        let netrom = self.routes.iter().find(|r| r.via == via);
        inp3.map(|r| Hop::Inp3(*r)).or_else(|| netrom.map(|r| Hop::Netrom(*r)))
    }

    /// Take an INP3 route: refresh the one through the same neighbor,
    /// fill a free slot, or replace the slowest when faster.
    fn offer_inp3(&mut self, route: Inp3Route<P>) {
        if let Some(existing) = self.inp3.iter_mut().find(|r| r.via == route.via) {
            *existing = route;
        } else if self.inp3.len() < ROUTES_PER_DESTINATION {
            self.inp3.push(route);
        } else if let Some(slowest) = self
            .inp3
            .iter_mut()
            .max_by_key(|r| r.metric)
            .filter(|slowest| route.metric < slowest.metric)
        {
            *slowest = route;
        } else {
            return;
        }
        self.sort_inp3();
    }

    fn sort_inp3(&mut self) {
        self.inp3.sort_by_key(|r| r.metric);
    }

    fn lose_inp3(&mut self, via: Via<P>) {
        self.inp3.retain(|r| r.via != via);
    }

    /// The best route.
    pub fn best(&self) -> Option<&Route<P>> {
        self.routes.first()
    }

    /// Take a route: refresh the one through the same neighbor, fill
    /// a free slot, or replace the worst unlocked route when better.
    fn offer(&mut self, route: Route<P>) {
        if let Some(existing) = self.renew(route.via, route.obsolescence) {
            existing.quality = route.quality;
        } else if self.routes.len() < ROUTES_PER_DESTINATION {
            self.routes.push(route);
        } else if let Some(worst) = self
            .routes
            .iter_mut()
            .filter(|r| !r.is_locked())
            .min_by_key(|r| r.quality)
            .filter(|worst| route.quality > worst.quality)
        {
            *worst = route;
        } else {
            return;
        }
        self.sort();
    }

    fn renew(&mut self, via: Via<P>, obsolescence: Obsolescence) -> Option<&mut Route<P>> {
        let route = self.routes.iter_mut().find(|r| r.via == via)?;
        route.obsolescence = route.obsolescence.refreshed(obsolescence);
        Some(route)
    }

    /// Forget the unlocked route through a neighbor.
    fn withdraw(&mut self, via: Via<P>) {
        self.routes.retain(|r| r.via != via || r.is_locked());
    }

    fn sort(&mut self) {
        self.routes.sort_by_key(|r| std::cmp::Reverse(r.quality));
    }
}

// ---------------------------------------------------------------------------
// The table
// ---------------------------------------------------------------------------

/// What the node is and how it keeps its table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Params {
    /// The node's callsign.
    pub node: station::Id,
    /// The node's alias.
    pub alias: Alias,
    /// Broadcast intervals a freshly heard route lives without being
    /// heard again.
    pub obsolescence_init: NonZeroU8,
    /// Routes heard at a lower quality are not taken.
    pub min_quality: u8,
    /// How many destinations the table holds; past it the worst
    /// unlocked, inactive one makes room.
    pub max_destinations: NonZeroUsize,
    /// INP3, where the node does it.
    pub inp3: Option<Inp3Params>,
}

/// How the node does INP3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inp3Params {
    /// Routes over this many hops are not taken.
    pub max_hops: u8,
    /// Routes slower than this are not taken.
    pub max_time: Duration,
    /// A route is told as worse when its time is over this percent of
    /// what was last told (LinBPQ 120).
    pub negative_percent: u16,
    /// A route is told as better when its time is under this percent
    /// of what was last told (LinBPQ 80).
    pub positive_percent: u16,
}

impl Inp3Params {
    fn limited(&self, metric: Metric) -> Metric {
        match metric {
            Metric::Reachable { time, hops }
                if hops.get() <= self.max_hops && time.duration() <= self.max_time =>
            {
                metric
            }
            Metric::Reachable { .. } | Metric::Unreachable => Metric::Unreachable,
        }
    }
}

impl Default for Inp3Params {
    fn default() -> Self {
        Self {
            max_hops: 4,
            max_time: Duration::from_secs(90),
            negative_percent: 120,
            positive_percent: 80,
        }
    }
}

/// A port's NET/ROM policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port {
    /// What a neighbor first heard on this port is worth.
    pub quality: Quality,
    /// Whether to rescale routes heard here by what the other end
    /// thinks of its link to us.
    pub normalize: bool,
}

/// Where a received NET/ROM frame goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Routed<P> {
    /// For this node.
    Local(Frame),
    /// For another node, one hop older, through a neighbor.
    Forward {
        /// The neighbor to send it to.
        via: Via<P>,
        /// The frame, aged.
        frame: Frame,
    },
    /// No hops left.
    Expired,
    /// No route to its destination.
    NoRoute,
}

/// The routing table.
#[derive(Debug, Clone)]
pub struct Table<P> {
    params: Params,
    neighbors: BTreeMap<Via<P>, Neighbor<P>>,
    destinations: BTreeMap<station::Id, Destination<P>>,
    /// Callsigns this node answers to itself, with their aliases and
    /// the quality each is advertised at.
    applications: BTreeMap<(station::Id, Alias), Quality>,
    addresses: Addresses,
}

impl<P: Copy + Ord + fmt::Debug> Table<P> {
    /// An empty table for the node `params` describes.
    pub fn new(params: Params) -> Self {
        let addresses = Addresses::new(params.node, BTreeSet::new());
        Self {
            params,
            neighbors: BTreeMap::new(),
            destinations: BTreeMap::new(),
            applications: BTreeMap::new(),
            addresses,
        }
    }

    pub fn advertise(&mut self, address: station::Id, alias: Alias, quality: Quality) {
        self.applications.insert((address, alias), quality);
    }

    pub fn addresses_are(&mut self, addresses: BTreeSet<station::Id>) {
        self.addresses = Addresses::new(self.params.node, addresses);
        self.drop_routes_to_ourselves();
    }

    fn drop_routes_to_ourselves(&mut self) {
        let ours: Vec<_> =
            self.destinations.keys().copied().filter(|&id| self.is_our_own(id)).collect();
        for id in ours {
            if !self.forget(id)
                && let Some(configured) = self.destinations.get_mut(&id)
            {
                configured.keep_only_what_is_configured();
            }
        }
    }

    pub fn withdraw(&mut self, address: station::Id, alias: Alias) {
        self.applications.remove(&(address, alias));
    }

    fn aliases_of(&self, address: station::Id) -> impl Iterator<Item = Alias> + '_ {
        self.applications.keys().filter(move |(of, _)| *of == address).map(|(_, alias)| *alias)
    }

    pub fn alias(&self) -> Alias {
        let configured = Some(self.params.alias).filter(|alias| !alias.is_blank());
        let advertised = || self.aliases_of(self.params.node).next();
        configured.or_else(advertised).unwrap_or(Alias::BLANK)
    }

    fn names(&self) -> impl Iterator<Item = (station::Id, Alias, Quality)> + '_ {
        let (node, heads) = (self.params.node, (self.params.node, self.alias()));
        self.applications.iter().filter(move |(name, _)| **name != heads).map(
            move |(&(address, alias), &quality)| {
                (address, alias, if address == node { Quality::MAX } else { quality })
            },
        )
    }

    /// Whether a frame for `address` is for this node.
    pub fn is_our_own(&self, address: station::Id) -> bool {
        self.addresses.contains(address)
    }

    fn make_destination(&mut self, id: station::Id) -> Option<&mut Destination<P>> {
        if self.is_our_own(id) {
            return None;
        }
        reach(&mut self.destinations, id, self.params.max_destinations)
    }

    /// What the node is.
    pub fn params(&self) -> &Params {
        &self.params
    }

    /// Every neighbor, in name order.
    pub fn neighbors(&self) -> impl Iterator<Item = &Neighbor<P>> {
        self.neighbors.values()
    }

    /// Every destination, in callsign order.
    pub fn destinations(&self) -> impl Iterator<Item = &Destination<P>> {
        self.destinations.values()
    }

    /// A destination by callsign, or by alias.
    pub fn find(&self, name: &str) -> Option<&Destination<P>> {
        if let Ok(id) = name.parse::<station::Id>()
            && let Some(destination) = self.destinations.get(&id)
        {
            return Some(destination);
        }
        let alias = Alias::new(name)?;
        self.destinations.values().find(|d| d.is_called(alias))
    }

    pub fn advertising(&self, alias: Alias, through: Option<Via<P>>) -> Option<station::Id> {
        self.destinations
            .values()
            .filter(|d| d.is_called(alias))
            .filter_map(|d| {
                let hop = through.map_or_else(|| d.hop(), |via| d.hop_through(via))?;
                Some((hop.rank(), d.id))
            })
            .min()
            .map(|(_, id)| id)
    }

    pub fn advertised_here(&self, alias: Alias) -> Option<station::Id> {
        let ours = self.names().find(|(_, advertised, _)| *advertised == alias);
        ours.map(|(id, ..)| id).or_else(|| (self.alias() == alias).then_some(self.params.node))
    }

    /// The best route to a node.
    pub fn best(&self, destination: station::Id) -> Option<&Route<P>> {
        self.destinations.get(&destination)?.best()
    }

    /// The router's word that these destinations, and no others, are in
    /// use: in use, one is kept with no routes and never evicted.
    pub fn set_active(&mut self, active: &BTreeSet<station::Id>) {
        for d in self.destinations.values_mut() {
            d.active = active.contains(&d.id);
        }
    }

    /// A configured route: the neighbor and a destination for it,
    /// both locked, at this quality.
    pub fn lock(&mut self, via: Via<P>, quality: Quality) {
        let neighbor = self.neighbors.entry(via).or_insert_with(|| Neighbor::new(via, quality));
        neighbor.quality = quality;
        neighbor.locked = true;
        let destination =
            self.destinations.entry(via.id).or_insert_with(|| Destination::new(via.id));
        destination.locked = true;
        destination.routes.retain(Route::is_locked);
        destination.offer(Route { via, quality, obsolescence: Obsolescence::Locked });
    }

    pub fn unlock(&mut self, via: Via<P>) -> bool {
        let Some(neighbor) = self.neighbors.get_mut(&via).filter(|n| n.locked) else {
            return false;
        };
        neighbor.locked = false;
        for d in self.destinations.values_mut() {
            d.routes.retain(|r| !(r.is_locked() && r.via == via));
            d.locked = d.routes.iter().any(Route::is_locked);
        }
        self.drop_unkept();
        true
    }

    pub fn forget(&mut self, destination: station::Id) -> bool {
        if self.destinations.get(&destination).is_none_or(|d| d.locked) {
            return false;
        }
        self.destinations.remove(&destination).is_some()
    }

    /// A frame from `node` came in through `via`, so that is a way
    /// to it: a neighbor at the port's quality if not one already,
    /// and a route to the node through it, as LinBPQ's CHECKL3TABLES
    /// makes sure a node that spoke to us can be answered.  A locked
    /// destination is left as configured.
    pub fn learn(&mut self, node: station::Id, via: Via<P>, port: Port) {
        let Some(neighbor) = self.neighbor(via, port) else {
            return;
        };
        let quality = neighbor.quality;
        let obsolescence = Obsolescence::Count(self.params.obsolescence_init);
        let known = self.destinations.get_mut(&node);
        if known.and_then(|d| d.renew(via, obsolescence)).is_none() {
            self.hear_netrom(node, via, Some(quality));
        }
    }

    fn neighbor(&mut self, via: Via<P>, port: Port) -> Option<&mut Neighbor<P>> {
        if via.id == self.params.node {
            return None;
        }
        Some(self.neighbors.entry(via).or_insert_with(|| Neighbor::new(via, port.quality)))
    }

    fn hear_netrom(
        &mut self,
        node: station::Id,
        via: Via<P>,
        quality: Option<Quality>,
    ) -> Option<&mut Destination<P>> {
        let Params { min_quality, obsolescence_init, .. } = self.params;
        let Some(quality) = quality.filter(|quality| quality.get() >= min_quality) else {
            if let Some(d) = self.destinations.get_mut(&node) {
                d.withdraw(via);
            }
            return None;
        };
        let d = self.make_destination(node)?;
        if !d.locked {
            let obsolescence = Obsolescence::Count(obsolescence_init);
            d.offer(Route { via, quality, obsolescence });
        }
        Some(d)
    }

    fn hear_inp3(
        &mut self,
        node: station::Id,
        via: Via<P>,
        metric: Metric,
    ) -> Option<&mut Destination<P>> {
        let metric = self.params.inp3?.limited(metric);
        if metric == Metric::Unreachable {
            if let Some(d) = self.destinations.get_mut(&node) {
                d.lose_inp3(via);
            }
            return None;
        }
        let d = self.make_destination(node)?;
        // A lock is the NET/ROM route's (LinBPQ locks by
        // obsolescence count); the INP3 way to a configured
        // neighbor is learned like any other.
        d.offer_inp3(Inp3Route { via, metric });
        Some(d)
    }

    /// A NODES broadcast heard from `from` on a port with this policy.
    /// A sender not yet a neighbor becomes one at the port's quality;
    /// a sender is a destination reachable through itself.  Our
    /// own broadcast, heard again through a digipeater, is nothing.
    pub fn heard_nodes(&mut self, from: Via<P>, port: Port, nodes: &Nodes) {
        let Some(neighbor) = self.neighbor(from, port) else {
            return;
        };
        if !neighbor.locked {
            neighbor.quality = port.quality;
        }
        let neighbor_quality = neighbor.quality;
        self.sender_reachable(from, nodes.alias, neighbor_quality);

        for entry in &nodes.entries {
            if entry.destination == self.params.node {
                self.heard_of_ourselves(from, entry);
                continue;
            }
            if self.is_our_own(entry.destination) {
                // Ours: what others say of the way to it is not a
                // route we take.
                continue;
            }
            let quality = self.quality_through(from, port, entry, neighbor_quality);
            let obsolescence = self.params.obsolescence_init.get();
            if let Some(d) = self.hear_netrom(entry.destination, from, quality)
                && (entry.best_neighbor == from.id || d.believes(from))
            {
                d.called(entry.alias, Heard::Nodes { obsolescence });
            }
        }
    }

    /// The sender of a broadcast is a destination reachable through
    /// itself, at the neighbor's quality, under the alias it gives.
    fn sender_reachable(&mut self, from: Via<P>, alias: Alias, neighbor_quality: Quality) {
        self.hear_netrom(from.id, from, Some(neighbor_quality));
        // An alias learned here is learned nowhere else: a
        // RIF that repeats it would find it set and tell no
        // neighbor of it.
        let obsolescence = self.params.obsolescence_init.get();
        if let Some(sender) = self.destinations.get_mut(&from.id) {
            sender.called(alias, Heard::Nodes { obsolescence });
        }
    }

    /// The other end's entry for us says what it thinks of its link
    /// to us, when its next hop to us is us: taken once, so a reload
    /// learns the current value.
    fn heard_of_ourselves(&mut self, from: Via<P>, entry: &NodesEntry) {
        if entry.best_neighbor == self.params.node
            && let Some(neighbor) = self.neighbors.get_mut(&from)
        {
            neighbor.other_end.learn(entry.quality);
        }
    }

    /// The quality of the route an entry offers through the sender,
    /// or `None` for a withdrawal: a route whose next hop is us is a
    /// loop, and one with no quality is a withdrawal.
    fn quality_through(
        &mut self,
        from: Via<P>,
        port: Port,
        entry: &NodesEntry,
        neighbor_quality: Quality,
    ) -> Option<Quality> {
        if entry.best_neighbor == self.params.node {
            return None;
        }
        let advertised = entry.quality?;
        if entry.best_neighbor == from.id {
            // The sender's own application: its quality is whatever
            // it chose, taken as is.
            return neighbor_quality.through(advertised);
        }
        let neighbor = self.neighbors.get_mut(&from)?;
        neighbor.other_end.raise(advertised);
        let advertised = advertised.min(Quality::RELAYED_MAX);
        let quality = neighbor_quality.through(advertised)?;
        match neighbor.other_end.quality() {
            Some(other_end) if port.normalize => {
                let scaled = u16::from(quality.get()) * u16::from(neighbor_quality.get())
                    / u16::from(other_end.get());
                Quality::new(
                    u8::try_from(scaled.min(u16::from(neighbor_quality.get()))).unwrap_or(u8::MAX),
                )
            }
            _ => Some(quality),
        }
    }

    /// What to advertise on a port, as UI frame bodies no longer than
    /// `paclen`: every destination's best route at or above the
    /// minimum quality, a route on the same port worth 230/256 of
    /// itself so the far side prefers another way round.
    pub fn nodes_for(&self, port: P, paclen: usize) -> Vec<Vec<u8>> {
        let learned = self.destinations.values().filter(|d| !self.is_our_own(d.id));
        let ways =
            learned.filter_map(|d| self.way_told(d, port).map(|(via, worth)| (d, via, worth)));
        let learned = ways.flat_map(|(d, via, quality)| {
            d.aliases.or_blank().map(move |alias| NodesEntry {
                destination: d.id,
                alias,
                best_neighbor: via.id,
                quality: Some(quality),
            })
        });
        Nodes { alias: self.alias(), entries: self.own_entries().chain(learned).collect() }
            .fragments(paclen)
    }

    pub fn own_nodes(&self, paclen: usize) -> Vec<Vec<u8>> {
        Nodes { alias: self.alias(), entries: self.own_entries().collect() }.fragments(paclen)
    }

    fn own_entries(&self) -> impl Iterator<Item = NodesEntry> + '_ {
        self.names().map(|(destination, alias, quality)| NodesEntry {
            destination,
            alias,
            best_neighbor: self.params.node,
            quality: Some(quality),
        })
    }

    fn way_told(&self, d: &Destination<P>, port: P) -> Option<(Via<P>, Quality)> {
        // An INP3 route is worth what its time and hops say.
        let (via, quality) = match d.hop()? {
            Hop::Inp3(r) => (r.via, inp3_quality(r.metric)?),
            Hop::Netrom(r) => (r.via, r.quality),
        };
        if quality.get() < self.params.min_quality {
            return None;
        }
        let quality = if via.port == port {
            Quality::new((u16::from(quality.get()) * 230 / 256) as u8).unwrap_or(Quality::MIN)
        } else {
            quality
        };
        Some((via, quality))
    }

    /// Where a received frame goes.  Its origin becomes a destination
    /// with no routes yet, so that what it tells us later has a home.
    pub fn route(&mut self, frame: Frame) -> Routed<P> {
        let origin = frame.network.origin().id();
        let destination = frame.network.destination().id();
        self.make_destination(origin);
        if self.is_our_own(destination) {
            return Routed::Local(frame);
        }
        let Some(frame) = frame.forwarded() else {
            return Routed::Expired;
        };
        match self.hop(destination) {
            Some(hop) => Routed::Forward { via: hop.via(), frame },
            None => Routed::NoRoute,
        }
    }

    /// The way to a node: INP3's word before NET/ROM's.
    pub fn hop(&self, destination: station::Id) -> Option<Hop<P>> {
        self.destinations.get(&destination)?.hop()
    }

    pub fn ways(&self, destination: station::Id) -> impl Iterator<Item = Via<P>> + '_ {
        self.destinations.get(&destination).into_iter().flat_map(Destination::neighbors)
    }

    pub fn has_way_besides(&self, destination: station::Id, besides: Via<P>) -> bool {
        self.destinations.get(&destination).is_some_and(|d| {
            d.neighbors().any(|via| via != besides && d.hop_through(via).is_some())
        })
    }

    // --- INP3 ---

    pub fn interlink(&mut self, via: Via<P>, peer: Peer, port: Port) {
        let Some(neighbor) = self.neighbor(via, port) else {
            return;
        };
        let before = neighbor.peer();
        let told = neighbor.inp3.take().and_then(|interlink| interlink.told);
        neighbor.inp3 = Some(Interlink { peer, told });
        // Made again at another transport time, what was learned at
        // the old one moves to the new.
        if let Some(before) = before {
            self.move_routes_through(via, before.transport, peer.transport);
        }
    }

    pub fn measured(&mut self, via: Via<P>, peer: Peer, port: Port) {
        self.interlink(via, peer, port);
        if let Some(interlink) = self.interlink_to(via) {
            interlink.told = Some(Told::default());
        }
    }

    fn interlink_to(&mut self, via: Via<P>) -> Option<&mut Interlink> {
        self.neighbors.get_mut(&via)?.inp3.as_mut()
    }

    /// The transport time to `via` is now `transport`, never under
    /// 10 ms: every INP3 route through it moves as far as it did
    /// (LinBPQ's UpdateTTforRoute).
    pub fn transport_changed(&mut self, via: Via<P>, transport: Duration) {
        let Some(Interlink { peer, .. }) = self.interlink_to(via) else {
            return;
        };
        let before = peer.transport;
        *peer = Peer::new(transport, peer.max_hops, peer.max_time);
        let after = peer.transport;
        self.move_routes_through(via, before, after);
    }

    fn move_routes_through(&mut self, via: Via<P>, before: Duration, after: Duration) {
        if before == after {
            return;
        }
        let moved_route = |d: &Destination<P>| {
            let route = d.inp3.iter().find(|r| r.via == via)?;
            let Metric::Reachable { time, hops } = route.metric else {
                return None;
            };
            let said = time.duration().saturating_sub(before);
            Some((d.id, Metric::new(said + after, hops.get())))
        };
        let moved: Vec<_> = self.destinations.values().filter_map(moved_route).collect();
        for (node, metric) in moved {
            self.hear_inp3(node, via, metric);
        }
        self.drop_unkept();
    }

    fn drop_unkept(&mut self) {
        self.destinations.retain(|_, d| d.is_kept());
    }

    pub fn interlink_lost(&mut self, via: Via<P>) {
        if let Some(n) = self.neighbors.get_mut(&via) {
            n.inp3 = None;
        }
        for d in self.destinations.values_mut() {
            d.lose_inp3(via);
        }
        self.drop_unkept();
    }

    /// A RIF heard from `from`, an INP3 neighbor: each RIP a route
    /// through it, our transport time added, within our limits.  A
    /// negative one is the neighbor's own word that it cannot reach
    /// the node, so every unlocked route through it goes, the NET/ROM
    /// one included.
    pub fn heard_rif(&mut self, from: Via<P>, rif: &Rif) {
        let Some(peer) = self.neighbors.get(&from).and_then(Neighbor::peer) else {
            return;
        };
        for rip in &rif.rips {
            if rip.metric == Metric::Unreachable {
                self.hear_netrom(rip.node, from, None);
            }
            let Some(d) = self.hear_inp3(rip.node, from, rip.metric.plus(peer.transport)) else {
                continue;
            };
            let options = telling::besides_alias(&rip.options);
            if !options.is_empty() && d.best_inp3().is_some_and(|best| best.via == from) {
                d.options = options;
            }
            let the_nodes_own =
                matches!(rip.metric, Metric::Reachable { hops, .. } if hops.get() == 1);
            if the_nodes_own || d.believes(from) {
                d.called(rip.alias().unwrap_or(Alias::BLANK), Heard::Rif);
            }
        }
        self.drop_unkept();
    }

    /// A broadcast interval has passed: every unlocked route is a step
    /// older, one at zero is forgotten, and a destination with none
    /// left goes unless it is active.
    pub fn age(&mut self) {
        for d in self.destinations.values_mut() {
            d.aliases.age();
            d.routes.retain_mut(|r| match r.obsolescence.aged() {
                Some(aged) => {
                    r.obsolescence = aged;
                    true
                }
                None => false,
            });
        }
        self.drop_unkept();
    }

    pub fn forget_unused_neighbors(&mut self, has_link: impl Fn(Via<P>) -> bool) {
        let ways: BTreeSet<Via<P>> =
            self.destinations.values().flat_map(Destination::neighbors).collect();
        self.neighbors
            .retain(|via, n| n.locked || n.inp3.is_some() || ways.contains(via) || has_link(*via));
    }

    pub fn age_inp3_aliases(&mut self) {
        for d in self.destinations.values_mut() {
            d.aliases.age_inp3();
        }
    }

    /// A link to a neighbor was lost: it and every unlocked route
    /// through it are worth two thirds of what they were, so another
    /// way is preferred until NODES broadcasts restore this one.
    pub fn link_lost(&mut self, via: Via<P>) {
        if let Some(n) = self.neighbors.get_mut(&via)
            && !n.locked
        {
            n.quality = n.quality.derated();
        }
        for d in self.destinations.values_mut() {
            let mut changed = false;
            for r in d.routes.iter_mut().filter(|r| r.via == via && !r.is_locked()) {
                r.quality = r.quality.derated();
                changed = true;
            }
            if changed {
                d.sort();
            }
        }
    }
}

impl<P: Copy> Neighbor<P> {
    fn new(via: Via<P>, quality: Quality) -> Self {
        Self { via, quality, locked: false, other_end: OtherEnd::Unknown, inp3: None }
    }
}

/// The destination for `id`, making one when there is room, or room
/// can be made: the worst unlocked, inactive destination goes, one
/// with no routes before any with.
fn reach<P: Copy + Ord + fmt::Debug>(
    destinations: &mut BTreeMap<station::Id, Destination<P>>,
    id: station::Id,
    max_destinations: NonZeroUsize,
) -> Option<&mut Destination<P>> {
    if !destinations.contains_key(&id) {
        if destinations.len() >= max_destinations.get() {
            let victim = destinations
                .values()
                .filter(|d| !d.locked && !d.active)
                .min_by_key(|d| d.hop().map(|hop| Reverse(hop.rank())))?
                .id;
            destinations.remove(&victim);
        }
        destinations.insert(id, Destination::new(id));
    }
    destinations.get_mut(&id)
}

#[cfg(test)]
mod tests;
