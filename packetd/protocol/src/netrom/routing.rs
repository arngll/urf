// SPDX-License-Identifier: MIT

//! The NET/ROM routing table: who our neighbors are, which nodes are
//! reachable through them, and at what quality.
//!
//! The table learns from NODES broadcasts.  A neighbor's own quality
//! is the port's; a route heard from it is worth
//! `(neighbor * advertised + 128) / 256`, so quality falls with every
//! hop.  Each destination keeps its three best routes, best first, and
//! every route ages: a route not refreshed within `obsolescence_init`
//! broadcast intervals is dropped, and a destination with no routes
//! left goes unless the router says it is in use.
//!
//! The arithmetic is LinBPQ's (L3Code.c): 255 heard for an indirect
//! route is taken as 254 so a minimum quality of 255 admits only a
//! node's own applications, and where a port normalizes, a route is
//! rescaled by what the other end thinks of its link to us, learned
//! from its entry for our own callsign and raised by the best indirect
//! quality it reports.  A route whose next hop is us is a loop, and is
//! a withdrawal.  The logic of withdrawal, eviction, locks and derating
//! is ubpq's.
//!
//! A node's applications are callsigns it answers to itself: each is
//! advertised as a destination reached through the node, at the
//! quality the node chose for it (255 is how LinBPQ says "mine"),
//! and a frame for one is for this node.
//!
//! INP3 routes live beside the NET/ROM ones: a destination keeps up
//! to three by target time and hops, learned from RIFs off neighbors
//! whose interlink is measured, the receiver adding its own transport
//! time to what it hears (as LinBPQ from BPQ32003 on and XRouter do).
//! An INP3 route beats a NET/ROM route to the same node.  A route at
//! the horizon is negative: kept until the other neighbors have been
//! told, then dropped.  A route is never told to the neighbor it came
//! from (LinBPQ's split horizon; the spec allows it in place of poison
//! reverse), nor to a neighbor whose own limits it exceeds.
//!
//! The table is sans-IO and generic over the daemon's port key, `P`:
//! it needs to tell one port from another, and nothing more.

use std::collections::BTreeMap;
use std::fmt;
use std::num::{NonZeroU8, NonZeroUsize};

use winnow::combinator::repeat;
use winnow::error::ParserError;
use winnow::prelude::*;
use winnow::{binary, token};

use crate::station;
use crate::wire::{self, Input};

use super::frame::Frame;
use super::header::{self, NodeAddress};
use super::inp3::{Rif, Rip, RipOption, TargetTime};

/// Routes kept per destination, NET/ROM and INP3 each.
pub(crate) const ROUTES_PER_DESTINATION: usize = 3;

/// Hops at or beyond which an INP3 route is negative (LinBPQ sends 31).
pub(crate) const INP3_HOPS_NEGATIVE: u8 = 31;

/// A NODES broadcast entry: destination, alias, next hop, quality.
const ENTRY_LEN: usize = 21;

/// What a NODES broadcast starts with: the signature and the alias.
const NODES_PREFIX_LEN: usize = 7;

/// The byte that says a PID 0xCF UI frame is a NODES broadcast.
const NODES_SIGNATURE: u8 = 0xFF;

// ---------------------------------------------------------------------------
// Quality and alias
// ---------------------------------------------------------------------------

/// A route quality, 1 to 255.  Zero on the wire is not a quality: it
/// is a withdrawal, and is `None` where an `Option<Quality>` is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Quality(NonZeroU8);

impl Quality {
    /// The best there is.
    pub const MAX: Self = Self(NonZeroU8::new(255).unwrap());

    /// A quality, or `None` for zero.
    pub const fn new(value: u8) -> Option<Self> {
        match NonZeroU8::new(value) {
            Some(q) => Some(Self(q)),
            None => None,
        }
    }

    /// The quality as a number.
    pub const fn get(self) -> u8 {
        self.0.get()
    }

    /// What a route advertised at `advertised` is worth through a
    /// neighbor of quality `self`: `(self * advertised + 128) / 256`.
    fn through(self, advertised: Quality) -> Option<Quality> {
        let q = (u16::from(self.get()) * u16::from(advertised.get()) + 128) / 256;
        Self::new(q as u8)
    }

    /// Two thirds of this quality, and never less than 1: what a route
    /// is worth after the link it uses was lost.
    fn derated(self) -> Quality {
        Self::new(u8::try_from(u16::from(self.get()) * 2 / 3).unwrap_or(u8::MAX))
            .unwrap_or(Self(NonZeroU8::MIN))
    }
}

impl fmt::Display for Quality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A node's alias: six bytes, space padded, as it is on the wire.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Alias([u8; 6]);

impl Alias {
    /// Six spaces: no alias.
    pub const BLANK: Self = Self([b' '; 6]);

    /// An alias from text: one to six characters that LinBPQ would
    /// accept (0x20 to 0x7A), uppercased.
    pub fn new(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > 6 {
            return None;
        }
        let mut alias = [b' '; 6];
        for (slot, b) in alias.iter_mut().zip(bytes) {
            if !(0x20..=0x7A).contains(b) {
                return None;
            }
            *slot = b.to_ascii_uppercase();
        }
        Some(Self(alias))
    }

    /// The six bytes as they are on the wire.
    pub const fn bytes(self) -> [u8; 6] {
        self.0
    }

    /// Whether it is all spaces.
    pub fn is_blank(self) -> bool {
        self == Self::BLANK
    }
}

impl From<[u8; 6]> for Alias {
    fn from(bytes: [u8; 6]) -> Self {
        Self(bytes)
    }
}

impl Alias {
    /// The alias's characters without the padding: ASCII by
    /// construction.
    pub fn trimmed(&self) -> &[u8] {
        let end = self.0.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
        &self.0[..end]
    }
}

impl fmt::Display for Alias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(str::from_utf8(self.trimmed()).expect("an alias is ASCII"))
    }
}

impl fmt::Debug for Alias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Alias({self:?})", self = self.to_string())
    }
}

// ---------------------------------------------------------------------------
// The NODES broadcast
// ---------------------------------------------------------------------------

/// One destination advertised in a NODES broadcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodesEntry {
    /// The node advertised.
    pub destination: station::Id,
    /// Its alias.
    pub alias: Alias,
    /// The sender's next hop to the destination.
    pub best_neighbor: station::Id,
    /// The sender's quality to the destination; `None` withdraws it.
    pub quality: Option<Quality>,
}

/// A NODES broadcast: the sender's alias and what it can reach.  The
/// sender's callsign is the UI frame's source, not part of the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nodes {
    /// The sender's alias.
    pub alias: Alias,
    /// What the sender can reach.
    pub entries: Vec<NodesEntry>,
}

/// Why bytes are not a NODES broadcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodesError {
    /// Too short even for the signature and the alias.
    TooShort(usize),
    /// The first byte is not 0xFF.
    NotNodes(u8),
}

impl<'a> ParserError<Input<'a>> for NodesError {
    type Inner = Self;

    /// Reached only when a byte of the broadcast is wanted and none is
    /// left: it is this long.
    fn from_input(input: &Input<'a>) -> Self {
        Self::TooShort(wire::whole(input))
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

/// Seven bytes as a node, if they decode as one.
fn node(input: &mut Input<'_>) -> Result<Option<station::Id>, NodesError> {
    token::take(7usize)
        .map(|bytes| {
            NodeAddress::parser::<header::DecodeError>(&mut Input::new(bytes))
                .ok()
                .map(|node| node.id())
        })
        .parse_next(input)
}

impl fmt::Display for NodesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(n) => write!(f, "NODES broadcast too short: {n} bytes"),
            Self::NotNodes(b) => write!(f, "not a NODES broadcast: first byte 0x{b:02X}"),
        }
    }
}

impl Nodes {
    /// The body of a PID 0xCF UI frame as a NODES broadcast.  An
    /// entry whose callsigns do not decode is skipped, and bytes that
    /// are not a whole entry are ignored, as LinBPQ does.
    pub fn parse(payload: &[u8]) -> Result<Self, NodesError> {
        Self::parser(&mut Input::new(payload))
    }

    /// The signature, the alias, then whole entries while they last.
    fn parser(input: &mut Input<'_>) -> Result<Self, NodesError> {
        let (signature, alias) = (binary::u8, wire::array::<6, _>).parse_next(input)?;
        if signature != NODES_SIGNATURE {
            return Err(NodesError::NotNodes(signature));
        }
        let entries = repeat(0.., NodesEntry::parser)
            .fold(Vec::new, |mut entries, entry| {
                entries.extend(entry);
                entries
            })
            .parse_next(input)?;
        Ok(Self {
            alias: Alias(alias),
            entries,
        })
    }

    /// The body of a PID 0xCF UI frame.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(NODES_PREFIX_LEN + self.entries.len() * ENTRY_LEN);
        out.push(NODES_SIGNATURE);
        out.extend_from_slice(&self.alias.0);
        for entry in &self.entries {
            out.extend_from_slice(&entry.encode());
        }
        out
    }

    /// The broadcast as UI frame bodies no longer than `paclen`, at
    /// least one: a broadcast with nothing to advertise says the node
    /// is alive.
    pub fn fragments(&self, paclen: usize) -> Vec<Vec<u8>> {
        let per_frame = (paclen.saturating_sub(NODES_PREFIX_LEN) / ENTRY_LEN).max(1);
        if self.entries.is_empty() {
            return vec![self.encode()];
        }
        self.entries
            .chunks(per_frame)
            .map(|entries| {
                Self {
                    alias: self.alias,
                    entries: entries.to_vec(),
                }
                .encode()
            })
            .collect()
    }
}

impl NodesEntry {
    /// One entry: the node, its alias, the best neighbor to it, and
    /// the quality; `None`, the bytes read, for one whose callsigns do
    /// not decode.
    fn parser(input: &mut Input<'_>) -> Result<Option<Self>, NodesError> {
        let (destination, alias, best_neighbor, quality) =
            (node, wire::array::<6, _>, node, binary::u8).parse_next(input)?;
        let (Some(destination), Some(best_neighbor)) = (destination, best_neighbor) else {
            return Ok(None);
        };
        Ok(Some(Self {
            destination,
            alias: Alias(alias),
            best_neighbor,
            quality: Quality::new(quality),
        }))
    }

    fn encode(&self) -> [u8; ENTRY_LEN] {
        let mut out = [0u8; ENTRY_LEN];
        out[0..7].copy_from_slice(&NodeAddress::from(self.destination).encode());
        out[7..13].copy_from_slice(&self.alias.0);
        out[13..20].copy_from_slice(&NodeAddress::from(self.best_neighbor).encode());
        out[20] = self.quality.map_or(0, Quality::get);
        out
    }
}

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
    /// The INP3 interlink to it, once measured.
    pub inp3: Option<Peer>,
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
    /// Our transport time to it, in 10 ms: half the smoothed round
    /// trip, added to every target time heard from it.
    pub transport: u16,
    /// The most hops it takes, when it said.
    pub max_hops: Option<u8>,
    /// The slowest route it takes, when it said.
    pub max_time: Option<TargetTime>,
}

/// A way to a destination by measured time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inp3Route<P> {
    /// The neighbor it goes through.
    pub via: Via<P>,
    /// Routers between us and the node, this neighbor included.
    pub hops: u8,
    /// Our target time: what the neighbor said plus our transport
    /// time to it.
    pub time: TargetTime,
}

impl<P> Inp3Route<P> {
    /// At the horizon: not a way there any more, kept until told.
    pub fn is_negative(&self) -> bool {
        self.time.is_negative() || self.hops >= INP3_HOPS_NEGATIVE
    }
}

/// The NET/ROM quality an INP3 route is worth, for a NODES broadcast
/// and for those who think in quality: LinBPQ's inp3_tt2qual.
pub fn inp3_quality(time: TargetTime, hops: u8) -> Option<Quality> {
    if time.is_negative() || hops >= INP3_HOPS_NEGATIVE {
        return None;
    }
    let by_time = 254u16.saturating_sub(time.ticks() / 20);
    let by_hops = 254u16.saturating_sub(u16::from(hops));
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
    /// Broadcast intervals left before the route is forgotten.
    pub obsolescence: u8,
    /// Configured: never aged out, never derated, never replaced.
    pub locked: bool,
}

/// A node we know a way to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination<P> {
    /// The node's callsign.
    pub id: station::Id,
    /// The node's alias.
    pub alias: Alias,
    /// Configured: never evicted, and not learned about from NODES.
    pub locked: bool,
    /// The router says it is in use (a circuit, or frames waiting), so
    /// it is kept with no routes and never evicted.
    pub active: bool,
    /// Best first, at most [`ROUTES_PER_DESTINATION`].
    routes: Vec<Route<P>>,
    /// INP3 routes, fastest first, at most [`ROUTES_PER_DESTINATION`].
    inp3: Vec<Inp3Route<P>>,
    /// The target time the neighbors were last told, for the change
    /// thresholds; none until told.
    told: Option<TargetTime>,
    /// Learned from a RIF, or newly named, and not yet told to the
    /// other neighbors.
    new: bool,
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

    fn new(id: station::Id, alias: Alias) -> Self {
        Self {
            id,
            alias,
            locked: false,
            active: false,
            routes: Vec::new(),
            inp3: Vec::new(),
            told: None,
            new: false,
            options: Vec::new(),
        }
    }

    /// The routes, best first.
    pub fn routes(&self) -> &[Route<P>] {
        &self.routes
    }

    /// The INP3 routes, fastest first.
    pub fn inp3_routes(&self) -> &[Inp3Route<P>] {
        &self.inp3
    }

    /// The fastest INP3 route, if it is a way there.
    pub fn best_inp3(&self) -> Option<&Inp3Route<P>> {
        self.inp3.first().filter(|r| !r.is_negative())
    }

    /// The way there: INP3's word before NET/ROM's.
    pub fn hop(&self) -> Option<Hop<P>> {
        self.best_inp3()
            .map(|r| Hop::Inp3(*r))
            .or_else(|| self.best().map(|r| Hop::Netrom(*r)))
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
            .max_by_key(|r| (r.time, r.hops))
            .filter(|slowest| (route.time, route.hops) < (slowest.time, slowest.hops))
        {
            *slowest = route;
        } else {
            return;
        }
        self.sort_inp3();
    }

    fn sort_inp3(&mut self) {
        self.inp3.sort_by_key(|r| (r.time, r.hops));
    }

    /// The route through `via` is gone: the best is kept at the
    /// horizon so the other neighbors can be told, any other simply
    /// goes.  Returns whether it was the best.
    fn lose_inp3(&mut self, via: Via<P>) -> bool {
        match self.inp3.iter().position(|r| r.via == via) {
            Some(0) => {
                self.inp3[0].time = TargetTime::HORIZON;
                true
            }
            Some(at) => {
                self.inp3.remove(at);
                false
            }
            None => false,
        }
    }

    /// The best route.
    pub fn best(&self) -> Option<&Route<P>> {
        self.routes.first()
    }

    /// Take a route: refresh the one through the same neighbor, fill
    /// a free slot, or replace the worst unlocked route when better.
    fn offer(&mut self, route: Route<P>) {
        if let Some(existing) = self.routes.iter_mut().find(|r| r.via == route.via) {
            existing.quality = route.quality;
            existing.obsolescence = route.obsolescence;
            existing.locked |= route.locked;
        } else if self.routes.len() < ROUTES_PER_DESTINATION {
            self.routes.push(route);
        } else if let Some(worst) = self
            .routes
            .iter_mut()
            .filter(|r| !r.locked)
            .min_by_key(|r| r.quality)
            .filter(|worst| route.quality > worst.quality)
        {
            *worst = route;
        } else {
            return;
        }
        self.sort();
    }

    /// Forget the unlocked route through a neighbor.
    fn withdraw(&mut self, via: Via<P>) {
        self.routes.retain(|r| r.via != via || r.locked);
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
    pub obsolescence_init: u8,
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
    pub max_time: TargetTime,
    /// A route is told as worse when its time is over this percent of
    /// what was last told (LinBPQ 120).
    pub negative_percent: u16,
    /// A route is told as better when its time is under this percent
    /// of what was last told (LinBPQ 80).
    pub positive_percent: u16,
}

impl Default for Inp3Params {
    fn default() -> Self {
        Self {
            max_hops: 4,
            max_time: TargetTime::new(9_000),
            negative_percent: 120,
            positive_percent: 80,
        }
    }
}

/// What to tell a neighbor in a RIF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Telling {
    /// Our own node and applications, and every best route: for a
    /// neighbor whose interlink just came up, and the periodic
    /// refresh.
    Everything,
    /// Nodes just learned of.
    New,
    /// Routes that got worse, or went, by more than the threshold;
    /// `always` tells every one that changed at all.
    Negative {
        /// Tell every route that changed at all.
        always: bool,
    },
    /// Routes that got better by more than the threshold.
    Positive,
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
    applications: BTreeMap<station::Id, (Alias, Quality)>,
    /// This node's own entry, or an application's, has changed since
    /// the neighbors were last told what is new.
    own_new: bool,
    /// The alias the node was configured with, which an application
    /// advertising one replaces and withdrawing it restores.
    configured: Alias,
}

impl<P: Copy + Ord + fmt::Debug> Table<P> {
    /// An empty table for the node `params` describes.
    pub fn new(params: Params) -> Self {
        Self {
            configured: params.alias,
            params,
            neighbors: BTreeMap::new(),
            destinations: BTreeMap::new(),
            applications: BTreeMap::new(),
            own_new: false,
        }
    }

    /// A callsign this node answers to itself, advertised as reached
    /// through the node at `quality`.  An alias advertised for the
    /// node's own callsign is the node's alias.
    pub fn advertise(&mut self, callsign: station::Id, alias: Alias, quality: Quality) {
        if callsign == self.params.node {
            self.params.alias = alias;
        } else {
            self.applications.insert(callsign, (alias, quality));
        }
        self.own_new = true;
    }

    /// What was new has been told to every neighbor.
    pub fn forget_new(&mut self) {
        self.own_new = false;
        for d in self.destinations.values_mut() {
            d.new = false;
        }
    }

    /// No longer answered to.
    pub fn withdraw(&mut self, callsign: station::Id) {
        if callsign == self.params.node {
            self.params.alias = self.configured;
        } else {
            self.applications.remove(&callsign);
        }
    }

    /// Whether a frame for `callsign` is for this node.
    pub fn is_local(&self, callsign: station::Id) -> bool {
        callsign == self.params.node || self.applications.contains_key(&callsign)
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
        if let Ok(id) = station::Id::try_from(name)
            && let Some(destination) = self.destinations.get(&id)
        {
            return Some(destination);
        }
        let alias = Alias::new(name)?;
        self.destinations.values().find(|d| d.alias == alias)
    }

    /// The best route to a node.
    pub fn best(&self, destination: station::Id) -> Option<&Route<P>> {
        self.destinations.get(&destination)?.best()
    }

    /// The router's word that a destination is, or is no longer, in
    /// use: in use, it is kept with no routes and never evicted.
    pub fn set_active(&mut self, destination: station::Id, active: bool) {
        if let Some(d) = self.destinations.get_mut(&destination) {
            d.active = active;
        }
    }

    /// A configured route: the neighbor and a destination for it,
    /// both locked, at this quality.
    pub fn lock(&mut self, via: Via<P>, quality: Quality) {
        let neighbor = self
            .neighbors
            .entry(via)
            .or_insert_with(|| Neighbor::new(via, quality));
        neighbor.quality = quality;
        neighbor.locked = true;
        let destination = self
            .destinations
            .entry(via.id)
            .or_insert_with(|| Destination::new(via.id, Alias::BLANK));
        destination.locked = true;
        destination.offer(Route {
            via,
            quality,
            obsolescence: u8::MAX,
            locked: true,
        });
    }

    /// A frame from `node` came in through `via`, so that is a way
    /// to it: a neighbor at the port's quality if not one already,
    /// and a route to the node through it, as LinBPQ's CHECKL3TABLES
    /// makes sure a node that spoke to us can be answered.  A locked
    /// destination is left as configured.
    pub fn learn(&mut self, node: station::Id, via: Via<P>, port: Port) {
        if via.id == self.params.node || self.is_local(node) {
            return;
        }
        let neighbor = self
            .neighbors
            .entry(via)
            .or_insert_with(|| Neighbor::new(via, port.quality));
        let quality = neighbor.quality;
        let obsolescence = self.params.obsolescence_init;
        if let Some(d) = reach(
            &mut self.destinations,
            node,
            Alias::BLANK,
            self.params.max_destinations,
        ) && !d.locked
        {
            d.offer(Route {
                via,
                quality,
                obsolescence,
                locked: false,
            });
        }
    }

    /// A NODES broadcast heard from `from` on a port with this policy.
    /// A sender not yet a neighbor becomes one at the port's quality;
    /// a sender is always a destination reachable through itself.  Our
    /// own broadcast, heard again through a digipeater, is nothing.
    pub fn heard_nodes(&mut self, from: Via<P>, port: Port, nodes: &Nodes) {
        let node = self.params.node;
        if from.id == node {
            return;
        }
        let neighbor_quality = self
            .neighbors
            .entry(from)
            .or_insert_with(|| Neighbor::new(from, port.quality))
            .quality;
        self.sender_reachable(from, nodes.alias, neighbor_quality);

        for entry in &nodes.entries {
            if self.applications.contains_key(&entry.destination) {
                // Ours: what others say of the way to it is not a
                // route we take.
                continue;
            }
            if entry.destination == node {
                self.heard_of_ourselves(from, entry);
                continue;
            }
            let quality = self.quality_through(from, port, entry, neighbor_quality);
            if let Some(q) = quality
                && q.get() < self.params.min_quality
            {
                continue;
            }
            self.offer_or_withdraw(from, entry, quality);
        }
    }

    /// The sender of a broadcast is a destination reachable through
    /// itself, at the neighbor's quality, under the alias it gives.
    fn sender_reachable(&mut self, from: Via<P>, alias: Alias, neighbor_quality: Quality) {
        let Params {
            obsolescence_init,
            max_destinations,
            ..
        } = self.params;
        let Some(sender) = reach(&mut self.destinations, from.id, alias, max_destinations) else {
            return;
        };
        if !sender.locked {
            sender.offer(Route {
                via: from,
                quality: neighbor_quality,
                obsolescence: obsolescence_init,
                locked: false,
            });
        }
        if !alias.is_blank() && sender.alias != alias {
            sender.alias = alias;
            // An alias learned here is learned nowhere else: a
            // RIF that repeats it would find it set and tell no
            // neighbor of it (ukza-33l).
            sender.new = true;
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
        let advertised = if advertised == Quality::MAX {
            Quality::new(254).unwrap()
        } else {
            advertised
        };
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

    /// Offer the route an entry gives through the sender, or withdraw
    /// the sender's route when the entry withdraws it.  A withdrawal
    /// of what we never had is nothing.
    fn offer_or_withdraw(&mut self, from: Via<P>, entry: &NodesEntry, quality: Option<Quality>) {
        let Params {
            obsolescence_init,
            max_destinations,
            ..
        } = self.params;
        let destination = match quality {
            Some(_) => reach(
                &mut self.destinations,
                entry.destination,
                entry.alias,
                max_destinations,
            ),
            None => self.destinations.get_mut(&entry.destination),
        };
        let Some(destination) = destination else {
            return;
        };
        if !entry.alias.is_blank() && destination.alias != entry.alias {
            destination.alias = entry.alias;
            destination.new = true;
        }
        match quality {
            Some(quality) if !destination.locked => destination.offer(Route {
                via: from,
                quality,
                obsolescence: obsolescence_init,
                locked: false,
            }),
            Some(_) => {}
            None => destination.withdraw(from),
        }
    }

    /// What to advertise on a port, as UI frame bodies no longer than
    /// `paclen`: every destination's best route at or above the
    /// minimum quality, a route on the same port worth 230/256 of
    /// itself so the far side prefers another way round.
    pub fn nodes_for(&self, port: P, paclen: usize) -> Vec<Vec<u8>> {
        let applications = self
            .applications
            .iter()
            .map(|(&destination, &(alias, quality))| NodesEntry {
                destination,
                alias,
                best_neighbor: self.params.node,
                quality: Some(quality),
            });
        let learned = self
            .destinations
            .values()
            .filter(|d| !self.is_local(d.id))
            .filter_map(|d| {
                // An INP3 route is worth what its time and hops say.
                let (via, quality) = match d.hop()? {
                    Hop::Inp3(r) => (r.via, inp3_quality(r.time, r.hops)?),
                    Hop::Netrom(r) => (r.via, r.quality),
                };
                if quality.get() < self.params.min_quality {
                    return None;
                }
                let quality = if via.port == port {
                    Quality::new((u16::from(quality.get()) * 230 / 256) as u8)
                        .unwrap_or(Quality(NonZeroU8::MIN))
                } else {
                    quality
                };
                Some(NodesEntry {
                    destination: d.id,
                    alias: d.alias,
                    best_neighbor: via.id,
                    quality: Some(quality),
                })
            });
        Nodes {
            alias: self.params.alias,
            entries: applications.chain(learned).collect(),
        }
        .fragments(paclen)
    }

    /// Where a received frame goes.  Its origin becomes a destination
    /// with no routes yet, so that what it tells us later has a home.
    pub fn route(&mut self, frame: Frame) -> Routed<P> {
        let origin = frame.network.origin().id();
        let destination = frame.network.destination().id();
        if !self.is_local(origin) {
            reach(
                &mut self.destinations,
                origin,
                Alias::BLANK,
                self.params.max_destinations,
            );
        }
        if self.is_local(destination) {
            return Routed::Local(frame);
        }
        let Some(frame) = frame.forwarded() else {
            return Routed::Expired;
        };
        match self.hop(destination) {
            Some(hop) => Routed::Forward {
                via: hop.via(),
                frame,
            },
            None => Routed::NoRoute,
        }
    }

    /// The way to a node: INP3's word before NET/ROM's.
    pub fn hop(&self, destination: station::Id) -> Option<Hop<P>> {
        self.destinations.get(&destination)?.hop()
    }

    // --- INP3 ---

    /// The interlink to `via` is measured: it is an INP3 neighbor
    /// with this transport time and these limits, made one if new.
    pub fn interlink(&mut self, via: Via<P>, peer: Peer, port: Port) {
        let neighbor = self
            .neighbors
            .entry(via)
            .or_insert_with(|| Neighbor::new(via, port.quality));
        let before = neighbor.inp3.replace(peer);
        // Made again at another transport time, what was learned at
        // the old one moves to the new.
        if let Some(before) = before {
            self.move_routes_through(via, i32::from(peer.transport) - i32::from(before.transport));
        }
    }

    /// The transport time to `via` moved by `change` (in 10 ms): every
    /// INP3 route through it moves with it (LinBPQ's UpdateTTforRoute).
    pub fn transport_changed(&mut self, via: Via<P>, change: i32) {
        if let Some(peer) = self.neighbors.get_mut(&via).and_then(|n| n.inp3.as_mut()) {
            peer.transport =
                u16::try_from((i32::from(peer.transport) + change).clamp(1, 60_000)).unwrap_or(1);
        }
        self.move_routes_through(via, change);
    }

    fn move_routes_through(&mut self, via: Via<P>, change: i32) {
        if change == 0 {
            return;
        }
        for d in self.destinations.values_mut() {
            let mut moved = false;
            for r in d
                .inp3
                .iter_mut()
                .filter(|r| r.via == via && !r.is_negative())
            {
                let time = i32::from(r.time.ticks()) + change;
                if time > 0 {
                    r.time = TargetTime::new(u16::try_from(time.min(60_000)).unwrap_or(u16::MAX));
                    moved = true;
                }
            }
            if moved {
                d.sort_inp3();
            }
        }
    }

    /// The interlink to `via` is gone: its INP3 routes go, the best of
    /// each kept at the horizon so the other neighbors can be told.
    /// Returns whether any best route was lost.
    pub fn interlink_lost(&mut self, via: Via<P>) -> bool {
        if let Some(n) = self.neighbors.get_mut(&via) {
            n.inp3 = None;
        }
        let mut lost_best = false;
        for d in self.destinations.values_mut() {
            lost_best |= d.lose_inp3(via);
        }
        lost_best
    }

    /// A RIF heard from `from`, an INP3 neighbor: each RIP a route
    /// through it, our transport time added, within our limits.  A
    /// negative one is the neighbor's own word that it cannot reach
    /// the node, so every unlocked route through it goes, the NET/ROM
    /// one included.
    pub fn heard_rif(&mut self, from: Via<P>, rif: &Rif) {
        let Some(inp3) = self.params.inp3 else {
            return;
        };
        let Some(peer) = self.neighbors.get(&from).and_then(|n| n.inp3) else {
            return;
        };
        let max_destinations = self.params.max_destinations;
        for rip in &rif.rips {
            if self.is_local(rip.node) {
                continue;
            }
            if rip.time.is_negative() || rip.hops >= INP3_HOPS_NEGATIVE {
                if let Some(d) = self.destinations.get_mut(&rip.node) {
                    d.lose_inp3(from);
                    d.withdraw(from);
                }
                continue;
            }
            let time = rip.time.plus(peer.transport);
            if rip.hops > inp3.max_hops || time > inp3.max_time {
                continue;
            }
            let alias = rip.alias().unwrap_or(Alias::BLANK);
            let known = self.destinations.contains_key(&rip.node);
            let Some(d) = reach(&mut self.destinations, rip.node, alias, max_destinations) else {
                continue;
            };
            // A lock is the NET/ROM route's (LinBPQ locks by
            // obsolescence count); the INP3 way to a configured
            // neighbor is learned like any other.
            if !known {
                d.new = true;
            }
            if !alias.is_blank() && d.alias != alias {
                d.alias = alias;
                d.new = true;
            }
            if !rip.options.is_empty() {
                d.options = rip.options.clone();
            }
            d.offer_inp3(Inp3Route {
                via: from,
                hops: rip.hops,
                time,
            });
        }
    }

    /// What to tell the neighbor `to`, as RIFs of at most `paclen`
    /// bytes.  Nothing goes back the way it came, nothing about the
    /// neighbor itself, and nothing past the neighbor's limits; a
    /// negative route is sent at the horizon with 31 hops.  What is
    /// told is remembered, for the thresholds.
    pub fn rifs_for(&mut self, to: Via<P>, telling: Telling, paclen: usize) -> Vec<Rif> {
        let Some(inp3) = self.params.inp3 else {
            return Vec::new();
        };
        let Some(peer) = self.neighbors.get(&to).and_then(|n| n.inp3) else {
            return Vec::new();
        };
        let mut rips =
            if telling == Telling::Everything || (telling == Telling::New && self.own_new) {
                self.own_rips()
            } else {
                Vec::new()
            };
        for d in self.destinations.values_mut() {
            if d.id == to.id {
                continue;
            }
            let Some(best) = d.inp3.first().copied() else {
                continue;
            };
            if best.via == to {
                continue;
            }
            let negative = best.is_negative();
            let (hops, time) = if negative {
                (INP3_HOPS_NEGATIVE, TargetTime::HORIZON)
            } else {
                (best.hops + 1, best.time)
            };
            if !wanted(d.new, d.told, telling, time, inp3) || !within(peer, hops, time, negative) {
                continue;
            }
            d.told = Some(time);
            rips.push(rip_for(d, telling, hops, time));
        }
        Rif::framed(rips, paclen)
    }

    /// This node and its applications, each one hop away.
    fn own_rips(&self) -> Vec<Rip> {
        let own = Rip {
            node: self.params.node,
            hops: 1,
            time: TargetTime::new(1),
            options: alias_option(self.params.alias),
        };
        std::iter::once(own)
            .chain(self.applications.iter().map(|(&node, &(alias, _))| Rip {
                node,
                hops: 1,
                time: TargetTime::new(1),
                options: alias_option(alias),
            }))
            .collect()
    }

    /// The negative routes have been told: they go, the next best
    /// takes their place, and a destination with no way left at all
    /// goes unless it is active.
    pub fn forget_negative(&mut self) {
        for d in self.destinations.values_mut() {
            d.inp3.retain(|r| !r.is_negative());
            if d.inp3.is_empty() {
                d.told = None;
            }
        }
        self.destinations.retain(|_, d| d.is_kept());
    }

    /// A broadcast interval has passed: every unlocked route is a step
    /// older, one at zero is forgotten, and a destination with none
    /// left goes unless it is active.
    pub fn age(&mut self) {
        for d in self.destinations.values_mut() {
            d.routes.retain_mut(|r| {
                if r.locked {
                    return true;
                }
                r.obsolescence = r.obsolescence.saturating_sub(1);
                r.obsolescence > 0
            });
        }
        self.destinations.retain(|_, d| d.is_kept());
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
            for r in d.routes.iter_mut().filter(|r| r.via == via && !r.locked) {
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
        Self {
            via,
            quality,
            locked: false,
            other_end: OtherEnd::Unknown,
            inp3: None,
        }
    }
}

/// A RIP's alias option, when there is an alias.
fn alias_option(alias: Alias) -> Vec<RipOption> {
    if alias.is_blank() {
        Vec::new()
    } else {
        vec![RipOption::Alias(alias)]
    }
}

/// The destination for `id`, making one when there is room, or room
/// can be made: the worst unlocked, inactive destination goes, one
/// with no routes before any with.
fn reach<P: Copy + Ord + fmt::Debug>(
    destinations: &mut BTreeMap<station::Id, Destination<P>>,
    id: station::Id,
    alias: Alias,
    max_destinations: NonZeroUsize,
) -> Option<&mut Destination<P>> {
    if !destinations.contains_key(&id) {
        if destinations.len() >= max_destinations.get() {
            let victim = destinations
                .values()
                .filter(|d| !d.locked && !d.active)
                .min_by_key(|d| d.best().map(|r| r.quality))?
                .id;
            destinations.remove(&victim);
        }
        destinations.insert(id, Destination::new(id, alias));
    }
    destinations.get_mut(&id)
}

/// Whether a destination is told now: everything, only what is new,
/// or a route that got worse or better by the thresholds since it
/// was last told.
fn wanted(
    new: bool,
    told: Option<TargetTime>,
    telling: Telling,
    time: TargetTime,
    inp3: Inp3Params,
) -> bool {
    match telling {
        Telling::Everything => true,
        Telling::New => new,
        Telling::Negative { always } => match told {
            None => true,
            Some(told) => {
                let told = told.ticks();
                time.ticks() > told
                    && (always
                        || (time.ticks() - told >= 3
                            && u32::from(time.ticks()) * 100
                                >= u32::from(told) * u32::from(inp3.negative_percent)))
            }
        },
        Telling::Positive => match told {
            None => true,
            Some(told) => {
                let told = told.ticks();
                time.ticks() < told
                    && told - time.ticks() >= 3
                    && u32::from(time.ticks()) * 100
                        <= u32::from(told) * u32::from(inp3.positive_percent)
            }
        },
    }
}

/// Whether a route is within the neighbor's limits; a negative route
/// always is, since it withdraws rather than offers.
fn within(peer: Peer, hops: u8, time: TargetTime, negative: bool) -> bool {
    peer.max_hops.is_none_or(|max| negative || hops <= max)
        && peer.max_time.is_none_or(|max| negative || time <= max)
}

/// The RIP for a destination: its alias, and when everything or what
/// is new is told, the options learned with it.
fn rip_for<P>(d: &Destination<P>, telling: Telling, hops: u8, time: TargetTime) -> Rip {
    let mut options = alias_option(d.alias);
    if telling == Telling::Everything || telling == Telling::New {
        options.extend(
            d.options
                .iter()
                .filter(|o| !matches!(o, RipOption::Alias(_)))
                .cloned(),
        );
    }
    Rip {
        node: d.id,
        hops,
        time,
        options,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netrom::header::{NetworkHeader, Opcode, TransportHeader};
    use bytes::Bytes;

    fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    fn alias(s: &str) -> Alias {
        Alias::new(s).unwrap()
    }

    #[test]
    fn withdrawing_an_application_leaves_the_node_the_alias_it_was_configured_with() {
        let node = id("W5RLY");
        let mut table: Table<u8> = Table::new(Params {
            node,
            alias: alias("RELAY"),
            obsolescence_init: 6,
            min_quality: 10,
            max_destinations: NonZeroUsize::new(100).unwrap(),
            inp3: None,
        });
        assert_eq!(table.params().alias, alias("RELAY"));

        table.advertise(node, alias("NODE"), q(200));
        assert_eq!(
            table.params().alias,
            alias("NODE"),
            "an application advertising one for the node's own callsign replaces it"
        );

        table.withdraw(node);
        assert_eq!(
            table.params().alias,
            alias("RELAY"),
            "and withdrawing it leaves the configured alias, not nothing"
        );
    }

    fn q(n: u8) -> Quality {
        Quality::new(n).unwrap()
    }

    fn via(s: &str, port: u8) -> Via<u8> {
        Via { id: id(s), port }
    }

    fn params() -> Params {
        Params {
            node: id("NJ7P"),
            alias: alias("NJ7P"),
            obsolescence_init: 6,
            min_quality: 10,
            max_destinations: NonZeroUsize::new(200).unwrap(),
            inp3: Some(Inp3Params::default()),
        }
    }

    fn table() -> Table<u8> {
        Table::new(params())
    }

    const PORT: Port = Port {
        quality: Quality::MAX,
        normalize: false,
    };

    fn entry(dst: &str, best: &str, quality: u8) -> NodesEntry {
        NodesEntry {
            destination: id(dst),
            alias: Alias::BLANK,
            best_neighbor: id(best),
            quality: Quality::new(quality),
        }
    }

    fn nodes(entries: Vec<NodesEntry>) -> Nodes {
        Nodes {
            alias: alias("RAZOR"),
            entries,
        }
    }

    fn qualities(t: &Table<u8>, dst: &str) -> Vec<(Via<u8>, u8)> {
        t.destinations
            .get(&id(dst))
            .map(|d| d.routes.iter().map(|r| (r.via, r.quality.get())).collect())
            .unwrap_or_default()
    }

    // --- quality and alias ---

    #[test]
    fn quality_zero_is_a_withdrawal_and_arithmetic_rounds() {
        assert_eq!(Quality::new(0), None);
        assert_eq!(q(200).through(q(192)), Some(q(150)));
        assert_eq!(q(255).through(q(255)), Some(q(254)));
        assert_eq!(q(1).through(q(100)), None, "(1 * 100 + 128) / 256 is 0");
        assert_eq!(q(1).through(q(255)), Some(q(1)), "(255 + 128) / 256 is 1");
        assert_eq!(q(150).derated(), q(100));
        assert_eq!(q(1).derated(), q(1));
        assert_eq!(q(2).derated(), q(1));
    }

    #[test]
    fn an_alias_is_six_uppercase_bytes_and_shows_trimmed() {
        assert_eq!(alias("melb").bytes(), *b"MELB  ");
        assert_eq!(alias("MELB").to_string(), "MELB");
        assert_eq!(Alias::new(""), None);
        assert_eq!(Alias::new("TOOLONG"), None);
        assert_eq!(Alias::new("A\x01"), None);
        assert!(Alias::BLANK.is_blank());
        assert_eq!(Alias::from(*b"NODE  ").to_string(), "NODE");
        assert_eq!(format!("{:?}", alias("SYD")), "Alias(\"SYD\")");
    }

    // --- the NODES codec ---

    #[test]
    fn a_nodes_broadcast_roundtrips_and_parse_strips_the_prefix() {
        let broadcast = nodes(vec![
            NodesEntry {
                destination: id("VK3XX"),
                alias: alias("MELB"),
                best_neighbor: id("VK3XX-1"),
                quality: Quality::new(200),
            },
            NodesEntry {
                destination: id("W1AW"),
                alias: alias("HIRAM"),
                best_neighbor: id("VK3XX-1"),
                quality: None,
            },
        ]);
        let bytes = broadcast.encode();
        assert_eq!(bytes.len(), 7 + 2 * 21);
        assert_eq!(bytes[0], 0xFF);
        assert_eq!(&bytes[1..7], b"RAZOR ");
        assert_eq!(bytes[7 + 20], 200);
        assert_eq!(bytes[7 + 21 + 20], 0);
        assert_eq!(Nodes::parse(&bytes).unwrap(), broadcast);
    }

    #[test]
    fn linbpq_wire_format_is_signature_alias_then_entries() {
        let mut frame = vec![0xFF];
        frame.extend_from_slice(b"LNBPQ ");
        frame.extend_from_slice(&NodeAddress::from(id("KZ2X")).encode());
        frame.extend_from_slice(b"UBPQ  ");
        frame.extend_from_slice(&NodeAddress::from(id("G8BPQ")).encode());
        frame.push(192);
        let parsed = Nodes::parse(&frame).unwrap();
        assert_eq!(parsed.alias, alias("LNBPQ"));
        assert_eq!(
            parsed.entries,
            vec![NodesEntry {
                destination: id("KZ2X"),
                alias: alias("UBPQ"),
                best_neighbor: id("G8BPQ"),
                quality: Quality::new(192),
            }]
        );
    }

    #[test]
    fn what_is_not_a_nodes_broadcast_says_why_and_a_partial_entry_is_ignored() {
        assert_eq!(Nodes::parse(&[0xFF]), Err(NodesError::TooShort(1)));
        assert_eq!(Nodes::parse(&[0x00; 30]), Err(NodesError::NotNodes(0x00)));
        let mut bytes = nodes(vec![entry("W1AW", "W1AW", 5)]).encode();
        bytes.extend_from_slice(&[0; 5]);
        assert_eq!(Nodes::parse(&bytes).unwrap().entries.len(), 1);
        let empty = nodes(vec![]).encode();
        assert_eq!(empty.len(), 7);
        assert_eq!(Nodes::parse(&empty).unwrap().entries, vec![]);
    }

    #[test]
    fn an_entry_whose_callsign_does_not_decode_is_skipped_and_the_next_is_read() {
        let mut bytes = nodes(vec![entry("W1AW", "W1AW", 5), entry("K1AA", "W1AW", 6)]).encode();
        bytes[7..14].fill(0x40);
        assert_eq!(
            Nodes::parse(&bytes).unwrap().entries,
            vec![entry("K1AA", "W1AW", 6)]
        );
    }

    #[test]
    fn fragments_fit_paclen_and_an_empty_broadcast_still_says_alive() {
        let entries: Vec<_> = (0..15)
            .map(|i| entry(&format!("T{}X-{}", i / 10, i % 10), "NJ7P", 100))
            .collect();
        let frames = nodes(entries).fragments(236);
        assert_eq!(frames.len(), 2, "(236 - 7) / 21 is 10 per frame");
        assert_eq!(Nodes::parse(&frames[0]).unwrap().entries.len(), 10);
        assert_eq!(Nodes::parse(&frames[1]).unwrap().entries.len(), 5);
        assert!(frames.iter().all(|f| f.len() <= 236));

        let frames = nodes(vec![entry("A1A", "A1A", 1); 3]).fragments(128);
        assert_eq!(frames.len(), 1, "(128 - 7) / 21 is 5");
        let frames = nodes(vec![entry("A1A", "A1A", 1); 3]).fragments(20);
        assert_eq!(frames.len(), 3, "too small for one: one per frame anyway");

        assert_eq!(nodes(vec![]).fragments(236), vec![nodes(vec![]).encode()]);
    }

    // --- hearing NODES ---

    #[test]
    fn the_sender_becomes_a_neighbor_and_a_destination_through_itself() {
        let mut t = table();
        t.heard_nodes(
            via("VK2RZA", 1),
            Port {
                quality: q(200),
                normalize: false,
            },
            &nodes(vec![]),
        );
        let n = t.neighbors().next().unwrap();
        assert_eq!(
            (n.via, n.quality, n.locked),
            (via("VK2RZA", 1), q(200), false)
        );
        let d = t.find("VK2RZA").unwrap();
        assert_eq!(d.alias, alias("RAZOR"));
        assert_eq!(qualities(&t, "VK2RZA"), vec![(via("VK2RZA", 1), 200)]);
        assert_eq!(d.best().unwrap().obsolescence, 6);
        assert_eq!(t.find("razor").map(|d| d.id), Some(id("VK2RZA")));
    }

    #[test]
    fn a_route_heard_is_worth_the_product_rounded_and_refreshes() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        let port = Port {
            quality: q(200),
            normalize: false,
        };
        let heard = nodes(vec![NodesEntry {
            alias: alias("HIRAM"),
            ..entry("W1AW", "W1AW", 200)
        }]);
        t.heard_nodes(from, port, &heard);
        // (200 * 200 + 128) / 256 = 156.
        assert_eq!(qualities(&t, "W1AW"), vec![(from, 156)]);
        assert_eq!(t.find("HIRAM").unwrap().id, id("W1AW"));

        t.age();
        assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, 5);
        t.heard_nodes(from, port, &heard);
        assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, 6);
        assert_eq!(
            qualities(&t, "W1AW").len(),
            1,
            "the same neighbor refreshes, not adds"
        );
    }

    #[test]
    fn a_withdrawal_removes_the_route_and_passes_the_minimum_quality_gate() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
        assert!(t.best(id("W1AW")).is_some());
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 0)]));
        assert_eq!(qualities(&t, "W1AW"), vec![]);
        assert!(t.find("W1AW").is_some(), "the destination waits for age()");
        t.age();
        assert!(t.find("W1AW").is_none());

        // A withdrawal of what we never had makes nothing.
        t.heard_nodes(from, PORT, &nodes(vec![entry("NOBODY", "NOBODY", 0)]));
        assert!(t.find("NOBODY").is_none());
    }

    #[test]
    fn a_route_below_the_minimum_quality_is_not_taken() {
        let mut t = table();
        // (50 * 40 + 128) / 256 = 8, below 10.
        t.heard_nodes(
            via("VK2RZA", 1),
            Port {
                quality: q(50),
                normalize: false,
            },
            &nodes(vec![entry("W1AW", "W1AW", 40)]),
        );
        assert!(t.find("W1AW").is_none());
    }

    #[test]
    fn our_own_broadcast_heard_again_is_nothing() {
        let mut t = table();
        t.heard_nodes(
            via("NJ7P", 1),
            PORT,
            &nodes(vec![entry("W1AW", "W1AW", 200)]),
        );
        assert_eq!(t.neighbors().count(), 0);
        assert_eq!(t.destinations().count(), 0);
    }

    #[test]
    fn a_route_to_us_is_skipped_and_a_route_through_us_is_a_loop() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
        t.heard_nodes(
            from,
            PORT,
            &nodes(vec![
                entry("NJ7P", "VK2RZA", 255),
                entry("W1AW", "NJ7P", 255),
            ]),
        );
        assert!(t.find("NJ7P").is_none());
        assert_eq!(
            qualities(&t, "W1AW"),
            vec![],
            "withdrawn: the next hop was us"
        );
    }

    #[test]
    fn three_routes_best_first_and_a_better_one_replaces_the_worst() {
        let mut t = table();
        for (i, quality) in [100u8, 150, 200].into_iter().enumerate() {
            let from = via(&format!("N{i}X"), 1);
            t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", quality)]));
        }
        assert_eq!(
            qualities(&t, "W1AW"),
            vec![
                (via("N2X", 1), 199),
                (via("N1X", 1), 149),
                (via("N0X", 1), 100)
            ]
        );
        // (255 * 120 + 128) / 256 = 120 replaces 100.
        t.heard_nodes(
            via("N3X", 1),
            PORT,
            &nodes(vec![entry("W1AW", "W1AW", 120)]),
        );
        assert_eq!(
            qualities(&t, "W1AW"),
            vec![
                (via("N2X", 1), 199),
                (via("N1X", 1), 149),
                (via("N3X", 1), 120)
            ]
        );
        // 50 is worse than all three: ignored.
        t.heard_nodes(via("N4X", 1), PORT, &nodes(vec![entry("W1AW", "W1AW", 50)]));
        assert_eq!(qualities(&t, "W1AW").len(), 3);
        assert!(
            !qualities(&t, "W1AW")
                .iter()
                .any(|(v, _)| *v == via("N4X", 1))
        );
    }

    #[test]
    fn the_alias_is_refreshed_only_when_the_entry_has_one() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        t.heard_nodes(
            from,
            PORT,
            &nodes(vec![NodesEntry {
                alias: alias("HIRAM"),
                ..entry("W1AW", "W1AW", 200)
            }]),
        );
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
        assert_eq!(t.find("W1AW").unwrap().alias, alias("HIRAM"));
        t.heard_nodes(
            from,
            PORT,
            &nodes(vec![NodesEntry {
                alias: alias("NEWONE"),
                ..entry("W1AW", "W1AW", 200)
            }]),
        );
        assert_eq!(t.find("W1AW").unwrap().alias, alias("NEWONE"));
        // The sender's own alias too.
        t.heard_nodes(
            from,
            PORT,
            &Nodes {
                alias: Alias::BLANK,
                entries: vec![],
            },
        );
        assert_eq!(t.find("VK2RZA").unwrap().alias, alias("RAZOR"));
    }

    // --- the other end's quality ---

    #[test]
    fn linbpq_takes_255_as_254_for_an_indirect_route_but_not_an_application() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        t.heard_nodes(
            from,
            PORT,
            &nodes(vec![
                entry("W1AW", "W1AW", 255),
                entry("BBS", "VK2RZA", 255),
            ]),
        );
        // Indirect: (255 * 254 + 128) / 256 = 253.  The sender's own
        // application: (255 * 255 + 128) / 256 = 254.
        assert_eq!(qualities(&t, "W1AW"), vec![(from, 253)]);
        assert_eq!(qualities(&t, "BBS"), vec![(from, 254)]);
    }

    #[test]
    fn the_other_end_is_learned_from_our_own_entry_once_and_raised_by_indirect_routes() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        t.heard_nodes(from, PORT, &nodes(vec![entry("NJ7P", "NJ7P", 150)]));
        assert_eq!(
            t.neighbors().next().unwrap().other_end,
            OtherEnd::Learned(Some(q(150)))
        );
        // Taken once: a later entry for us does not lower it.
        t.heard_nodes(from, PORT, &nodes(vec![entry("NJ7P", "NJ7P", 100)]));
        assert_eq!(
            t.neighbors().next().unwrap().other_end,
            OtherEnd::Learned(Some(q(150)))
        );
        // The best indirect route heard raises it.
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 180)]));
        assert_eq!(
            t.neighbors().next().unwrap().other_end,
            OtherEnd::Learned(Some(q(180)))
        );
        // An entry for us whose next hop is not us says nothing.
        let mut fresh = table();
        fresh.heard_nodes(from, PORT, &nodes(vec![entry("NJ7P", "K1A", 150)]));
        assert_eq!(
            fresh.neighbors().next().unwrap().other_end,
            OtherEnd::Unknown
        );
    }

    #[test]
    fn a_normalizing_port_rescales_by_the_other_end_and_caps_at_the_neighbor() {
        let from = via("VK2RZA", 1);
        let port = Port {
            quality: q(200),
            normalize: true,
        };
        let mut t = table();
        // Other end thinks 100 of us; it advertises W1AW at 150:
        // (200 * 150 + 128) / 256 = 117, then 117 * 200 / 150 = 156.
        t.heard_nodes(from, port, &nodes(vec![entry("NJ7P", "NJ7P", 100)]));
        t.heard_nodes(from, port, &nodes(vec![entry("W1AW", "W1AW", 150)]));
        // Hearing 150 raised other_end to 150 first: 117 * 200 / 150.
        assert_eq!(qualities(&t, "W1AW"), vec![(from, 156)]);

        // Capped at the neighbor's own quality.
        let mut t = table();
        t.heard_nodes(from, port, &nodes(vec![entry("NJ7P", "NJ7P", 20)]));
        t.heard_nodes(from, port, &nodes(vec![entry("W1AW", "W1AW", 30)]));
        // other_end rises to 30; (200 * 30 + 128) / 256 = 23; 23 * 200 / 30 = 153.
        assert_eq!(qualities(&t, "W1AW"), vec![(from, 153)]);
        t.heard_nodes(from, port, &nodes(vec![entry("W2AW", "W2AW", 200)]));
        // other_end 200; (200 * 200 + 128) / 256 = 156; 156 * 200 / 200 = 156.
        // But W1AW's earlier route stands; now cap: other_end 200 and a
        // route at 250: (200 * 250 + 128) / 256 = 195; 195 * 200 / 250 = 156.
        t.heard_nodes(from, port, &nodes(vec![entry("W3AW", "W3AW", 250)]));
        // other_end rose to 250: 195 * 200 / 250 = 156.
        assert_eq!(qualities(&t, "W3AW"), vec![(from, 156)]);

        // A port that does not normalize takes the product as is.
        let mut t = table();
        let plain = Port {
            quality: q(200),
            normalize: false,
        };
        t.heard_nodes(from, plain, &nodes(vec![entry("NJ7P", "NJ7P", 100)]));
        t.heard_nodes(from, plain, &nodes(vec![entry("W1AW", "W1AW", 150)]));
        assert_eq!(qualities(&t, "W1AW"), vec![(from, 117)]);
    }

    // --- locks and eviction ---

    #[test]
    fn a_locked_route_is_configured_and_nothing_heard_moves_it() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        t.lock(from, q(220));
        let n = t.neighbors().next().unwrap();
        assert!(n.locked);
        assert_eq!(n.quality, q(220));
        let d = t.find("VK2RZA").unwrap();
        assert!(d.locked);
        assert!(d.best().unwrap().locked);
        assert_eq!(d.best().unwrap().obsolescence, 255);

        // Its own NODES does not change the locked destination.
        t.heard_nodes(
            from,
            Port {
                quality: q(10),
                normalize: false,
            },
            &nodes(vec![entry("VK2RZA", "VK2RZA", 5)]),
        );
        assert_eq!(qualities(&t, "VK2RZA"), vec![(from, 220)]);
        assert_eq!(
            t.find("VK2RZA").unwrap().alias,
            alias("RAZOR"),
            "the alias is learned"
        );
        for _ in 0..300 {
            t.age();
        }
        assert_eq!(qualities(&t, "VK2RZA"), vec![(from, 220)]);
        t.link_lost(from);
        assert_eq!(qualities(&t, "VK2RZA"), vec![(from, 220)]);
        assert_eq!(t.neighbors().next().unwrap().quality, q(220));
    }

    #[test]
    fn a_locked_route_is_never_the_one_replaced_and_a_withdrawal_leaves_it() {
        let mut t = table();
        let locked = via("N0X", 1);
        t.lock(locked, q(50));
        let d = t.destinations.get_mut(&id("N0X")).unwrap();
        d.locked = false; // Learn about it, but keep its locked route.
        t.heard_nodes(via("N1X", 1), PORT, &nodes(vec![entry("N0X", "N0X", 100)]));
        t.heard_nodes(via("N2X", 1), PORT, &nodes(vec![entry("N0X", "N0X", 200)]));
        // 60 beats the locked 50, but the locked route stays: it must
        // beat the worst unlocked, 100.
        t.heard_nodes(via("N3X", 1), PORT, &nodes(vec![entry("N0X", "N0X", 60)]));
        assert_eq!(
            qualities(&t, "N0X"),
            vec![(via("N2X", 1), 199), (via("N1X", 1), 100), (locked, 50)]
        );
        t.heard_nodes(via("N3X", 1), PORT, &nodes(vec![entry("N0X", "N0X", 120)]));
        assert_eq!(
            qualities(&t, "N0X"),
            vec![(via("N2X", 1), 199), (via("N3X", 1), 120), (locked, 50)]
        );
        t.heard_nodes(locked, PORT, &nodes(vec![entry("N0X", "N0X", 0)]));
        assert_eq!(qualities(&t, "N0X").last(), Some(&(locked, 50)));
    }

    #[test]
    fn a_full_table_evicts_the_worst_idle_unlocked_destination_or_takes_nothing() {
        let mut t = Table::new(Params {
            max_destinations: NonZeroUsize::new(3).unwrap(),
            ..params()
        });
        let from = via("VK2RZA", 1);
        // The sender is one; two more fill it.
        t.heard_nodes(
            from,
            PORT,
            &nodes(vec![entry("LOW", "LOW", 50), entry("HIGH", "HIGH", 200)]),
        );
        assert_eq!(t.destinations().count(), 3);
        t.heard_nodes(from, PORT, &nodes(vec![entry("NEW", "NEW", 100)]));
        assert!(t.find("LOW").is_none(), "the worst went");
        assert!(t.find("NEW").is_some());

        // Active and locked destinations stay; the sender itself is
        // the only idle one and goes.
        t.set_active(id("NEW"), true);
        t.destinations.get_mut(&id("HIGH")).unwrap().locked = true;
        t.heard_nodes(from, PORT, &nodes(vec![entry("NEWER", "NEWER", 100)]));
        assert!(t.find("NEWER").is_some());
        assert!(t.find("VK2RZA").is_none());
        // Now nothing is evictable: the entry is not taken.
        t.set_active(id("NEWER"), true);
        t.heard_nodes(from, PORT, &nodes(vec![entry("NEWEST", "NEWEST", 100)]));
        assert!(t.find("NEWEST").is_none());
        assert_eq!(t.destinations().count(), 3);
    }

    #[test]
    fn eviction_takes_a_destination_with_no_routes_before_any_with() {
        let mut t = Table::new(Params {
            max_destinations: NonZeroUsize::new(2).unwrap(),
            ..params()
        });
        let from = via("VK2RZA", 1);
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 0)]));
        assert!(t.find("W1AW").is_some());
        t.heard_nodes(from, PORT, &nodes(vec![entry("NEW", "NEW", 20)]));
        assert!(t.find("W1AW").is_none());
        assert!(t.find("VK2RZA").is_some());
    }

    // --- ageing, link loss ---

    #[test]
    fn ageing_forgets_routes_at_zero_and_destinations_not_in_use() {
        let mut t = Table::new(Params {
            obsolescence_init: 2,
            ..params()
        });
        let from = via("VK2RZA", 1);
        t.heard_nodes(from, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
        t.set_active(id("W1AW"), true);
        t.age();
        assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, 1);
        t.age();
        assert_eq!(qualities(&t, "W1AW"), vec![]);
        assert!(t.find("W1AW").is_some(), "active: kept with no routes");
        assert!(t.find("VK2RZA").is_none(), "idle: gone");
        t.set_active(id("W1AW"), false);
        t.age();
        assert!(t.find("W1AW").is_none());
    }

    #[test]
    fn a_lost_link_derates_the_neighbor_and_its_routes_so_another_way_wins() {
        let mut t = table();
        let n1 = via("VK2RZA", 1);
        let n2 = via("VK3ABC", 2);
        t.heard_nodes(
            n1,
            Port {
                quality: q(150),
                normalize: false,
            },
            &nodes(vec![]),
        );
        t.heard_nodes(
            n2,
            Port {
                quality: q(200),
                normalize: false,
            },
            &nodes(vec![]),
        );
        t.heard_nodes(n1, PORT, &nodes(vec![entry("W1AW", "W1AW", 255)]));
        t.heard_nodes(n2, PORT, &nodes(vec![entry("W1AW", "W1AW", 170)]));
        // n1: (150 * 254 + 128) / 256 = 149; n2: (200 * 170 + 128) / 256 = 133.
        assert_eq!(qualities(&t, "W1AW"), vec![(n1, 149), (n2, 133)]);
        t.link_lost(n1);
        assert_eq!(t.neighbors().next().unwrap().quality, q(100));
        assert_eq!(qualities(&t, "W1AW"), vec![(n2, 133), (n1, 99)]);
        assert_eq!(t.best(id("W1AW")).unwrap().via, n2);
        // Derating stops at 1.
        for _ in 0..20 {
            t.link_lost(n1);
        }
        assert_eq!(qualities(&t, "W1AW")[1], (n1, 1));
    }

    // --- advertising ---

    fn parse_all(frames: &[Vec<u8>]) -> Vec<NodesEntry> {
        frames
            .iter()
            .flat_map(|f| Nodes::parse(f).unwrap().entries)
            .collect()
    }

    #[test]
    fn what_is_advertised_is_each_best_route_with_same_port_routes_adjusted() {
        let mut t = table();
        let n1 = via("VK2RZA", 1);
        let n2 = via("VK3ABC", 2);
        t.heard_nodes(
            n1,
            Port {
                quality: q(200),
                normalize: false,
            },
            &nodes(vec![]),
        );
        t.heard_nodes(
            n2,
            Port {
                quality: q(200),
                normalize: false,
            },
            &nodes(vec![]),
        );
        t.heard_nodes(
            n1,
            PORT,
            &nodes(vec![
                NodesEntry {
                    alias: alias("HIRAM"),
                    ..entry("W1AW", "W1AW", 230)
                },
                entry("LOW", "LOW", 12),
            ]),
        );
        // W1AW: (200 * 230 + 128) / 256 = 180 via n1.  LOW: 9, below 10, not taken.
        let on_port_2 = parse_all(&t.nodes_for(2, 236));
        assert_eq!(
            on_port_2,
            vec![
                NodesEntry {
                    destination: id("VK2RZA"),
                    alias: alias("RAZOR"),
                    best_neighbor: id("VK2RZA"),
                    quality: Quality::new(200),
                },
                NodesEntry {
                    destination: id("VK3ABC"),
                    alias: alias("RAZOR"),
                    best_neighbor: id("VK3ABC"),
                    quality: Quality::new(179),
                },
                NodesEntry {
                    destination: id("W1AW"),
                    alias: alias("HIRAM"),
                    best_neighbor: id("VK2RZA"),
                    quality: Quality::new(180),
                },
            ]
        );
        // On port 1 the routes via n1 are the same-port ones: 200 -> 179, 180 -> 161.
        let on_port_1 = parse_all(&t.nodes_for(1, 236));
        assert_eq!(
            on_port_1
                .iter()
                .map(|e| e.quality.unwrap().get())
                .collect::<Vec<_>>(),
            vec![179, 200, 161]
        );
        // The sender's alias in every frame is ours.
        let frames = t.nodes_for(1, 236);
        assert_eq!(Nodes::parse(&frames[0]).unwrap().alias, alias("NJ7P"));
    }

    #[test]
    fn an_empty_table_advertises_that_it_is_alive_and_never_itself() {
        let t = table();
        let alive = Nodes {
            alias: alias("NJ7P"),
            entries: vec![],
        };
        assert_eq!(t.nodes_for(1, 236), vec![alive.encode()]);

        let mut t = table();
        t.lock(via("NJ7P", 1), q(255));
        assert_eq!(parse_all(&t.nodes_for(2, 236)), vec![]);
    }

    #[test]
    fn an_alias_advertised_for_the_nodes_own_callsign_is_the_nodes_alias() {
        let mut t = table();
        t.advertise(id("NJ7P"), alias("SELF"), Quality::MAX);
        assert_eq!(t.params().alias, alias("SELF"));
        assert_eq!(
            t.nodes_for(1, 236),
            vec![
                Nodes {
                    alias: alias("SELF"),
                    entries: vec![],
                }
                .encode()
            ]
        );
        t.withdraw(id("NJ7P"));
        assert_eq!(
            t.params().alias,
            alias("NJ7P"),
            "withdrawing it leaves the alias the node was configured with"
        );
        assert!(t.is_local(id("NJ7P")), "the node is still itself");
    }

    #[test]
    fn an_application_is_advertised_through_the_node_at_its_quality_and_is_local() {
        let mut t = table();
        t.advertise(id("NJ7P-2"), alias("BBS"), Quality::MAX);
        t.advertise(id("NJ7P"), alias("SELF"), Quality::MAX);
        assert!(t.is_local(id("NJ7P-2")));
        assert!(t.is_local(id("NJ7P")));
        assert!(!t.is_local(id("W1AW")));
        assert_eq!(
            parse_all(&t.nodes_for(1, 236)),
            vec![NodesEntry {
                destination: id("NJ7P-2"),
                alias: alias("BBS"),
                best_neighbor: id("NJ7P"),
                quality: Some(Quality::MAX),
            }],
            "the node itself is never an entry"
        );
        // A frame for the application is for us, and a frame from it
        // makes no destination.
        assert!(matches!(
            t.route(frame("W1AW", "NJ7P-2", 7)),
            Routed::Local(_)
        ));
        t.route(frame("NJ7P-2", "W1AW", 7));
        assert!(t.find("NJ7P-2").is_none());
        // What a neighbor says of the way to our application is not
        // taken.
        t.heard_nodes(
            via("VK2RZA", 1),
            PORT,
            &nodes(vec![entry("NJ7P-2", "K1A", 200)]),
        );
        assert!(t.find("NJ7P-2").is_none());
        // Applications come first, before what was learned.
        t.heard_nodes(
            via("VK2RZA", 1),
            PORT,
            &nodes(vec![entry("W1AW", "W1AW", 200)]),
        );
        let advertised: Vec<_> = parse_all(&t.nodes_for(2, 236))
            .into_iter()
            .map(|e| e.destination)
            .collect();
        assert_eq!(advertised, vec![id("NJ7P-2"), id("VK2RZA"), id("W1AW")]);
        t.withdraw(id("NJ7P-2"));
        assert!(!t.is_local(id("NJ7P-2")));
        assert_eq!(parse_all(&t.nodes_for(1, 236)).len(), 2);
    }

    #[test]
    fn a_frame_from_a_node_teaches_the_way_it_came() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        t.learn(
            id("W1AW"),
            from,
            Port {
                quality: q(150),
                normalize: false,
            },
        );
        assert_eq!(t.neighbors().next().unwrap().quality, q(150));
        assert_eq!(qualities(&t, "W1AW"), vec![(from, 150)]);
        // Heard again: refreshed, not doubled; a known neighbor keeps
        // its quality.
        t.age();
        t.learn(
            id("W1AW"),
            from,
            Port {
                quality: q(10),
                normalize: false,
            },
        );
        assert_eq!(qualities(&t, "W1AW"), vec![(from, 150)]);
        assert_eq!(t.best(id("W1AW")).unwrap().obsolescence, 6);
        // Not ourselves, not our applications, not a locked destination.
        t.learn(id("NJ7P"), from, PORT);
        assert!(t.find("NJ7P").is_none());
        t.lock(via("K1A", 2), q(200));
        t.learn(id("K1A"), from, PORT);
        assert_eq!(qualities(&t, "K1A"), vec![(via("K1A", 2), 200)]);
    }

    #[test]
    fn a_same_port_route_at_quality_one_is_still_advertised_at_one() {
        let mut t = Table::new(Params {
            min_quality: 1,
            ..params()
        });
        t.heard_nodes(
            via("VK2RZA", 1),
            Port {
                quality: q(1),
                normalize: false,
            },
            &nodes(vec![]),
        );
        let entries = parse_all(&t.nodes_for(1, 236));
        assert_eq!(entries[0].quality, Quality::new(1));
    }

    // --- routing frames ---

    fn frame(origin: &str, destination: &str, ttl: u8) -> Frame {
        Frame {
            network: NetworkHeader::new(
                NodeAddress::from(id(origin)),
                NodeAddress::from(id(destination)),
                ttl,
            ),
            transport: TransportHeader::new(1, 2, 0, 0, Opcode::Information),
            info: Bytes::from_static(b"hi"),
        }
    }

    #[test]
    fn a_frame_for_us_is_local_and_its_origin_becomes_a_destination() {
        let mut t = table();
        let f = frame("W1AW", "NJ7P", 7);
        assert_eq!(t.route(f.clone()), Routed::Local(f));
        let d = t.find("W1AW").unwrap();
        assert_eq!(qualities(&t, "W1AW"), vec![]);
        assert_eq!(d.alias, Alias::BLANK);
        // Our own frames make no destination for us.
        t.route(frame("NJ7P", "W1AW", 7));
        assert!(t.find("NJ7P").is_none());
    }

    #[test]
    fn a_frame_for_another_node_is_forwarded_one_hop_older_or_dropped() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        t.heard_nodes(from, PORT, &nodes(vec![entry("VK3ABC", "VK3ABC", 200)]));
        match t.route(frame("W1AW", "VK3ABC", 5)) {
            Routed::Forward { via, frame } => {
                assert_eq!(via, from);
                assert_eq!(frame.network.ttl(), 4);
                assert_eq!(frame.info, Bytes::from_static(b"hi"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(t.route(frame("W1AW", "VK3ABC", 1)), Routed::Expired);
        assert_eq!(t.route(frame("W1AW", "NOBODY", 5)), Routed::NoRoute);
        assert_eq!(t.route(frame("W1AW", "NOBODY", 1)), Routed::Expired);
    }

    #[test]
    fn a_frame_from_an_unknown_origin_makes_no_destination_when_the_table_is_full() {
        let mut t = Table::new(Params {
            max_destinations: NonZeroUsize::new(1).unwrap(),
            ..params()
        });
        t.set_active(id("NONE"), true);
        t.lock(via("VK2RZA", 1), q(200));
        t.route(frame("W1AW", "NJ7P", 7));
        assert!(t.find("W1AW").is_none());
        assert!(t.find("VK2RZA").is_some());
    }

    // --- INP3 ---

    fn peer(transport: u16) -> Peer {
        Peer {
            transport,
            max_hops: Some(4),
            max_time: Some(TargetTime::new(9_000)),
        }
    }

    fn rip(node: &str, hops: u8, time: u16) -> Rip {
        Rip {
            node: id(node),
            hops,
            time: TargetTime::new(time),
            options: vec![],
        }
    }

    fn rif(rips: Vec<Rip>) -> Rif {
        Rif { rips }
    }

    fn inp3(t: &Table<u8>, dst: &str) -> Vec<(Via<u8>, u8, u16)> {
        t.destinations
            .get(&id(dst))
            .map(|d| {
                d.inp3_routes()
                    .iter()
                    .map(|r| (r.via, r.hops, r.time.ticks()))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn told(rifs: &[Rif]) -> Vec<(station::Id, u8, u16)> {
        rifs.iter()
            .flat_map(|r| r.rips.iter().map(|p| (p.node, p.hops, p.time.ticks())))
            .collect()
    }

    #[test]
    fn a_rif_from_a_measured_neighbor_makes_routes_with_our_time_added() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        // Not measured yet: nothing is taken.
        t.heard_rif(from, &rif(vec![rip("W1AW", 1, 100)]));
        assert!(t.find("W1AW").is_none());
        t.interlink(from, peer(20), PORT);
        t.heard_rif(
            from,
            &rif(vec![
                Rip {
                    options: vec![RipOption::Alias(alias("HIRAM"))],
                    ..rip("W1AW", 1, 100)
                },
                rip("NJ7P", 1, 5),
                rip("FAR", 5, 100),
                rip("SLOW", 1, 9_000),
            ]),
        );
        assert_eq!(inp3(&t, "W1AW"), vec![(from, 1, 120)]);
        assert_eq!(t.find("HIRAM").unwrap().id, id("W1AW"));
        assert!(t.find("NJ7P").is_none(), "ourselves");
        assert!(t.find("FAR").is_none(), "over max hops");
        assert!(t.find("SLOW").is_none(), "over max time once ours is added");
        assert!(matches!(t.hop(id("W1AW")), Some(Hop::Inp3(_))));
        // The neighbor is an INP3 neighbor now, at the port's quality.
        let n = t.neighbors().next().unwrap();
        assert_eq!(n.inp3, Some(peer(20)));
        assert_eq!(n.quality, Quality::MAX);
    }

    #[test]
    fn an_alias_a_nodes_broadcast_teaches_is_told_to_the_inp3_neighbors() {
        let mut t = table();
        let from = via("VK2RZA", 1);
        let to = via("N7LEM", 2);
        t.interlink(from, peer(20), PORT);
        t.interlink(to, peer(20), PORT);
        t.heard_rif(from, &rif(vec![rip("W1AW", 1, 100)]));
        t.rifs_for(to, Telling::New, 256);
        t.forget_new();

        // The alias comes of a NODES broadcast, which no RIF then
        // repeats: the neighbors are told all the same.
        t.heard_nodes(
            from,
            PORT,
            &nodes(vec![NodesEntry {
                alias: alias("HIRAM"),
                ..entry("W1AW", "VK2RZA", 200)
            }]),
        );
        let rips: Vec<Rip> = t
            .rifs_for(to, Telling::New, 256)
            .into_iter()
            .flat_map(|r| r.rips)
            .collect();
        assert_eq!(
            rips.iter().map(|r| (r.node, r.alias())).collect::<Vec<_>>(),
            vec![(id("W1AW"), Some(alias("HIRAM")))]
        );
        t.forget_new();
        assert!(t.rifs_for(to, Telling::New, 256).is_empty(), "told once");
    }

    #[test]
    fn inp3_routes_are_kept_fastest_first_and_the_slowest_replaced() {
        let mut t = table();
        for (i, time) in [(0u8, 300u16), (1, 100), (2, 200)] {
            let from = via(&format!("N{i}X"), 1);
            t.interlink(from, peer(10), PORT);
            t.heard_rif(from, &rif(vec![rip("W1AW", 1, time)]));
        }
        assert_eq!(
            inp3(&t, "W1AW"),
            vec![
                (via("N1X", 1), 1, 110),
                (via("N2X", 1), 1, 210),
                (via("N0X", 1), 1, 310)
            ]
        );
        let n3 = via("N3X", 1);
        t.interlink(n3, peer(10), PORT);
        t.heard_rif(n3, &rif(vec![rip("W1AW", 2, 150)]));
        assert_eq!(
            inp3(&t, "W1AW"),
            vec![
                (via("N1X", 1), 1, 110),
                (via("N3X", 1), 2, 160),
                (via("N2X", 1), 1, 210)
            ]
        );
        // Same time: fewer hops first.
        t.heard_rif(n3, &rif(vec![rip("W1AW", 3, 100)]));
        assert_eq!(
            inp3(&t, "W1AW")[..2],
            [(via("N1X", 1), 1, 110), (via("N3X", 1), 3, 110)]
        );
        // Slower than all three: ignored.
        let n4 = via("N4X", 1);
        t.interlink(n4, peer(10), PORT);
        t.heard_rif(n4, &rif(vec![rip("W1AW", 1, 500)]));
        assert_eq!(inp3(&t, "W1AW").len(), 3);
        assert!(!inp3(&t, "W1AW").iter().any(|r| r.0 == n4));
    }

    #[test]
    fn a_negative_rip_takes_the_route_away_and_the_best_waits_to_be_told() {
        let mut t = table();
        let a = via("N0X", 1);
        let b = via("N1X", 1);
        t.interlink(a, peer(10), PORT);
        t.interlink(b, peer(10), PORT);
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        t.heard_rif(b, &rif(vec![rip("W1AW", 1, 200)]));
        // Not the best: simply gone.
        t.heard_rif(b, &rif(vec![rip("W1AW", 1, 60_000)]));
        assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110)]);
        // The best: at the horizon until told, and not a way there.
        t.heard_rif(a, &rif(vec![rip("W1AW", 31, 100)]));
        assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 60_000)]);
        assert_eq!(t.hop(id("W1AW")), None);
        assert!(matches!(t.route(frame("K1A", "W1AW", 7)), Routed::NoRoute));
        t.forget_negative();
        assert!(t.find("W1AW").is_none());
    }

    #[test]
    fn a_negative_rip_takes_the_netrom_route_through_that_neighbor_away_too() {
        let mut t = table();
        let a = via("N0X", 1);
        t.interlink(a, peer(10), PORT);
        t.heard_nodes(a, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        assert_eq!(t.find("W1AW").unwrap().routes.len(), 1);

        t.heard_rif(a, &rif(vec![rip("W1AW", 31, 60_000)]));
        assert_eq!(t.find("W1AW").unwrap().routes, vec![]);
        assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 60_000)]);
        t.forget_negative();
        assert!(t.find("W1AW").is_none());
    }

    #[test]
    fn a_negative_rip_leaves_a_locked_route_alone() {
        let mut t = table();
        let a = via("N0X", 1);
        t.lock(a, Quality::new(200).unwrap());
        t.interlink(a, peer(10), PORT);
        t.heard_rif(a, &rif(vec![rip("N0X", 31, 60_000)]));
        assert_eq!(t.find("N0X").unwrap().routes.len(), 1);
        assert!(t.find("N0X").unwrap().routes[0].locked);
    }

    #[test]
    fn an_inp3_route_beats_a_netrom_one_and_is_advertised_as_quality() {
        let mut t = table();
        let nr = via("VK2RZA", 1);
        let ip = via("VK3ABC", 2);
        t.heard_nodes(nr, PORT, &nodes(vec![entry("W1AW", "W1AW", 200)]));
        assert!(matches!(t.hop(id("W1AW")), Some(Hop::Netrom(_))));
        t.interlink(ip, peer(10), PORT);
        t.heard_rif(ip, &rif(vec![rip("W1AW", 2, 190)]));
        let Some(Hop::Inp3(r)) = t.hop(id("W1AW")) else {
            panic!("INP3 first");
        };
        assert_eq!((r.via, r.hops, r.time.ticks()), (ip, 2, 200));
        match t.route(frame("K1A", "W1AW", 7)) {
            Routed::Forward { via, .. } => assert_eq!(via, ip),
            other => panic!("{other:?}"),
        }
        // NODES says the INP3 route's worth: 254 - 200/20 = 244, and
        // 254 - 2 hops = 252, so 244.
        let e = parse_all(&t.nodes_for(1, 236))
            .into_iter()
            .find(|e| e.destination == id("W1AW"))
            .unwrap();
        assert_eq!(
            (e.best_neighbor, e.quality),
            (id("VK3ABC"), Quality::new(244))
        );
        assert_eq!(inp3_quality(TargetTime::new(5_000), 3), Quality::new(4));
        assert_eq!(
            inp3_quality(TargetTime::new(6_000), 3),
            None,
            "254 - 300 is nothing"
        );
        assert_eq!(inp3_quality(TargetTime::HORIZON, 1), None);
        assert_eq!(inp3_quality(TargetTime::new(100), 31), None);
        // Gone at the horizon, NET/ROM's word stands again.
        t.interlink_lost(ip);
        assert!(matches!(t.hop(id("W1AW")), Some(Hop::Netrom(_))));
        t.forget_negative();
        assert!(t.find("W1AW").is_some(), "the NET/ROM route keeps it");
    }

    #[test]
    fn everything_told_to_a_new_neighbor_is_ours_and_every_best_route_not_its_own() {
        let mut t = table();
        t.advertise(id("NJ7P-2"), alias("BBS"), Quality::MAX);
        let a = via("N0X", 1);
        let b = via("N1X", 1);
        t.interlink(a, peer(10), PORT);
        t.interlink(b, peer(10), PORT);
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100), rip("N1X", 1, 50)]));
        t.heard_rif(b, &rif(vec![rip("W2AW", 2, 100)]));
        // To b: ourselves, the BBS, W1AW (via a, one hop more, our time
        // as it is: the receiver adds), not N1X (b itself), not W2AW
        // (b's own).
        assert_eq!(
            told(&t.rifs_for(b, Telling::Everything, 236)),
            vec![
                (id("NJ7P"), 1, 1),
                (id("NJ7P-2"), 1, 1),
                (id("W1AW"), 2, 110),
            ]
        );
        let rifs = t.rifs_for(a, Telling::Everything, 236);
        assert_eq!(
            told(&rifs),
            vec![
                (id("NJ7P"), 1, 1),
                (id("NJ7P-2"), 1, 1),
                (id("W2AW"), 3, 110)
            ]
        );
        assert_eq!(
            rifs[0].rips[1].alias(),
            Some(alias("BBS")),
            "applications go with their alias"
        );
        // Not to a neighbor that is not measured.
        assert!(
            t.rifs_for(via("N9X", 1), Telling::Everything, 236)
                .is_empty()
        );
        // Framed within paclen.
        assert!(t.rifs_for(b, Telling::Everything, 30).len() >= 2);
    }

    /// A node learned without its alias, then heard with one: what
    /// it is called is news, told again as a new node, so a name
    /// that arrives after the route reaches the next hop without
    /// waiting for the periodic refresh.
    #[test]
    fn an_alias_that_arrives_after_the_route_is_told_again() {
        let mut t = table();
        let a = via("N0X", 1);
        let b = via("N1X", 1);
        t.interlink(a, peer(10), PORT);
        t.interlink(b, peer(10), PORT);
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        let first = t.rifs_for(b, Telling::New, 236);
        assert_eq!(told(&first), vec![(id("W1AW"), 2, 110)]);
        assert_eq!(first[0].rips[0].alias(), None);
        t.heard_rif(
            a,
            &rif(vec![Rip {
                options: vec![RipOption::Alias(alias("HIRAM"))],
                ..rip("W1AW", 1, 100)
            }]),
        );
        let again = t.rifs_for(b, Telling::New, 236);
        assert_eq!(told(&again), vec![(id("W1AW"), 2, 110)]);
        assert_eq!(again[0].rips[0].alias(), Some(alias("HIRAM")));
    }

    /// The node's own alias, set after a neighbor was told
    /// everything, is news too: the next new-node RIF names this node
    /// with it.
    #[test]
    fn the_nodes_own_alias_set_later_is_told_as_new() {
        let mut t = table();
        let b = via("N1X", 1);
        t.interlink(b, peer(10), PORT);
        let _ = t.rifs_for(b, Telling::Everything, 236);
        assert!(t.rifs_for(b, Telling::New, 236).is_empty(), "nothing new");
        t.advertise(t.params().node, alias("NEWNAM"), Quality::new(200).unwrap());
        let news = t.rifs_for(b, Telling::New, 236);
        assert_eq!(news[0].rips[0].node, t.params().node);
        assert_eq!(news[0].rips[0].alias(), Some(alias("NEWNAM")));
    }

    /// A new node is news to every other neighbor, not only the
    /// first one told.
    #[test]
    fn a_new_node_is_told_to_every_other_neighbor() {
        let mut t = table();
        let a = via("N0X", 1);
        let b = via("N1X", 1);
        let c = via("N2X", 1);
        t.interlink(a, peer(10), PORT);
        t.interlink(b, peer(10), PORT);
        t.interlink(c, peer(10), PORT);
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        assert_eq!(
            told(&t.rifs_for(b, Telling::New, 236)),
            vec![(id("W1AW"), 2, 110)]
        );
        assert_eq!(
            told(&t.rifs_for(c, Telling::New, 236)),
            vec![(id("W1AW"), 2, 110)]
        );
        assert!(
            t.rifs_for(a, Telling::New, 236).is_empty(),
            "nothing goes back the way it came"
        );
    }

    #[test]
    fn new_nodes_are_told_once_and_changes_past_the_thresholds() {
        let mut t = table();
        let a = via("N0X", 1);
        let b = via("N1X", 1);
        t.interlink(a, peer(10), PORT);
        t.interlink(b, peer(10), PORT);
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        assert_eq!(
            told(&t.rifs_for(b, Telling::New, 236)),
            vec![(id("W1AW"), 2, 110)]
        );
        t.forget_new();
        assert!(t.rifs_for(b, Telling::New, 236).is_empty(), "told once");
        // A little slower: not worth telling.  Much slower: negative.
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 110)]));
        assert!(
            t.rifs_for(b, Telling::Negative { always: false }, 236)
                .is_empty()
        );
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 200)]));
        assert_eq!(
            told(&t.rifs_for(b, Telling::Negative { always: false }, 236)),
            vec![(id("W1AW"), 2, 210)]
        );
        assert!(
            t.rifs_for(b, Telling::Negative { always: false }, 236)
                .is_empty()
        );
        // Much faster: positive.
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        assert!(
            t.rifs_for(b, Telling::Negative { always: false }, 236)
                .is_empty()
        );
        assert_eq!(
            told(&t.rifs_for(b, Telling::Positive, 236)),
            vec![(id("W1AW"), 2, 110)]
        );
        // Gone: at the horizon with 31 hops, whatever the thresholds.
        t.interlink_lost(a);
        assert_eq!(
            told(&t.rifs_for(b, Telling::Negative { always: true }, 236)),
            vec![(id("W1AW"), 31, 60_000)]
        );
        t.forget_negative();
        assert!(t.find("W1AW").is_none());
    }

    #[test]
    fn a_neighbors_limits_keep_routes_it_would_not_take_from_it() {
        let mut t = table();
        let a = via("N0X", 1);
        let b = via("N1X", 1);
        t.interlink(a, peer(10), PORT);
        t.interlink(
            b,
            Peer {
                transport: 10,
                max_hops: Some(2),
                max_time: Some(TargetTime::new(150)),
            },
            PORT,
        );
        t.heard_rif(
            a,
            &rif(vec![
                rip("NEAR", 1, 100),
                rip("FAR", 2, 100),
                rip("SLOW", 1, 200),
            ]),
        );
        // NEAR: 2 hops, 110: fine.  FAR: 3 hops: over.  SLOW: 210: over.
        assert_eq!(
            told(&t.rifs_for(b, Telling::Everything, 236)),
            vec![(id("NJ7P"), 1, 1), (id("NEAR"), 2, 110)]
        );
        // FAR was kept from b, so b has not been told of it: when it
        // comes within b's limits it is told, not measured against a
        // telling that never happened (ukza-1nl.11).
        t.heard_rif(a, &rif(vec![rip("FAR", 1, 100)]));
        assert_eq!(
            told(&t.rifs_for(b, Telling::Positive, 236)),
            vec![(id("FAR"), 2, 110)]
        );
        // A negative route passes any limit.
        t.interlink_lost(a);
        // By callsign, as the table keeps them.
        assert_eq!(
            told(&t.rifs_for(b, Telling::Negative { always: true }, 236)),
            vec![
                (id("FAR"), 31, 60_000),
                (id("NEAR"), 31, 60_000),
                (id("SLOW"), 31, 60_000)
            ]
        );
    }

    #[test]
    fn a_change_in_transport_time_moves_every_route_through_the_neighbor() {
        let mut t = table();
        let a = via("N0X", 1);
        let b = via("N1X", 1);
        t.interlink(a, peer(10), PORT);
        t.interlink(b, peer(10), PORT);
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        t.heard_rif(b, &rif(vec![rip("W1AW", 1, 105)]));
        assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110), (b, 1, 115)]);
        t.transport_changed(a, 20);
        assert_eq!(inp3(&t, "W1AW"), vec![(b, 1, 115), (a, 1, 130)]);
        assert_eq!(t.neighbors().next().unwrap().inp3.unwrap().transport, 30);
        t.transport_changed(a, -25);
        assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 105), (b, 1, 115)]);
    }

    #[test]
    fn an_interlink_made_again_moves_what_it_taught_to_the_new_transport_time() {
        let mut t = table();
        let a = via("N0X", 1);
        // Provisional, from the neighbor's request, before we measured.
        t.interlink(a, peer(1), PORT);
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 101)]);
        t.interlink(a, peer(10), PORT);
        assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110)]);
        assert_eq!(t.neighbors().next().unwrap().inp3.unwrap().transport, 10);
        // Made again the same: nothing moves.
        t.interlink(a, peer(10), PORT);
        assert_eq!(inp3(&t, "W1AW"), vec![(a, 1, 110)]);
    }

    #[test]
    fn a_configured_neighbor_takes_inp3_routes_and_its_alias_though_locked() {
        let mut t = table();
        let a = via("N0X", 1);
        t.lock(a, q(200));
        t.interlink(a, peer(10), PORT);
        t.heard_rif(
            a,
            &rif(vec![Rip {
                options: vec![RipOption::Alias(alias("NODEA"))],
                ..rip("N0X", 1, 1)
            }]),
        );
        assert_eq!(inp3(&t, "N0X"), vec![(a, 1, 11)]);
        assert_eq!(t.find("N0X").unwrap().alias, alias("NODEA"));
        assert!(t.find("N0X").unwrap().locked, "the NET/ROM lock stands");
        assert!(matches!(t.hop(id("N0X")), Some(Hop::Inp3(_))));
        // And is told on to another neighbor with two hops.
        let b = via("N1X", 1);
        t.interlink(b, peer(10), PORT);
        assert_eq!(
            told(&t.rifs_for(b, Telling::Everything, 236)),
            vec![(id("NJ7P"), 1, 1), (id("N0X"), 2, 11)]
        );
    }

    #[test]
    fn a_node_that_does_not_do_inp3_hears_and_tells_nothing() {
        let mut t = Table::new(Params {
            inp3: None,
            ..params()
        });
        let a = via("N0X", 1);
        t.interlink(a, peer(10), PORT);
        t.heard_rif(a, &rif(vec![rip("W1AW", 1, 100)]));
        assert!(t.find("W1AW").is_none());
        assert!(t.rifs_for(a, Telling::Everything, 236).is_empty());
    }

    // --- theorems ---

    mod theorems {
        use super::*;
        use proptest::prelude::*;

        const CALLS: [&str; 8] = ["K1A", "K2B", "K3C", "K4D", "K5E", "K6F", "K7G", "NJ7P"];

        fn any_id() -> impl Strategy<Value = station::Id> {
            prop::sample::select(CALLS.to_vec()).prop_map(id)
        }

        fn any_alias() -> impl Strategy<Value = Alias> {
            prop::collection::vec(0x20u8..=0x7A, 6).prop_map(|v| Alias(v.try_into().unwrap()))
        }

        fn any_entry() -> impl Strategy<Value = NodesEntry> {
            (any_id(), any_alias(), any_id(), any::<u8>()).prop_map(
                |(destination, alias, best_neighbor, quality)| NodesEntry {
                    destination,
                    alias,
                    best_neighbor,
                    quality: Quality::new(quality),
                },
            )
        }

        fn any_nodes() -> impl Strategy<Value = Nodes> {
            (any_alias(), prop::collection::vec(any_entry(), 0..6))
                .prop_map(|(alias, entries)| Nodes { alias, entries })
        }

        fn any_via() -> impl Strategy<Value = Via<u8>> {
            (any_id(), 1u8..=3).prop_map(|(id, port)| Via { id, port })
        }

        #[derive(Debug, Clone)]
        enum Step {
            Heard(Via<u8>, bool, Nodes),
            Age,
            LinkLost(Via<u8>),
            Active(station::Id, bool),
        }

        fn any_step() -> impl Strategy<Value = Step> {
            prop_oneof![
                6 => (any_via(), any::<bool>(), any_nodes())
                    .prop_map(|(v, n, nodes)| Step::Heard(v, n, nodes)),
                1 => Just(Step::Age),
                1 => any_via().prop_map(Step::LinkLost),
                1 => (any_id(), any::<bool>()).prop_map(|(i, a)| Step::Active(i, a)),
            ]
        }

        fn run(steps: &[Step], max_destinations: usize, locked: Option<Via<u8>>) -> Table<u8> {
            let mut t = Table::new(Params {
                max_destinations: NonZeroUsize::new(max_destinations).expect("room for one"),
                ..params()
            });
            if let Some(via) = locked {
                t.lock(via, q(200));
            }
            for step in steps {
                match step {
                    Step::Heard(from, normalize, nodes) => t.heard_nodes(
                        *from,
                        Port {
                            quality: q(200),
                            normalize: *normalize,
                        },
                        nodes,
                    ),
                    Step::Age => t.age(),
                    Step::LinkLost(via) => t.link_lost(*via),
                    Step::Active(id, active) => t.set_active(*id, *active),
                }
            }
            t
        }

        proptest! {
            #[test]
            fn the_codec_roundtrips(nodes in any_nodes()) {
                prop_assert_eq!(Nodes::parse(&nodes.encode()).unwrap(), nodes);
            }

            #[test]
            fn fragments_fit_and_hold_every_entry(nodes in any_nodes(), paclen in 0usize..300) {
                let frames = nodes.fragments(paclen);
                prop_assert!(!frames.is_empty());
                let entries: Vec<_> = frames.iter().flat_map(|f| Nodes::parse(f).unwrap().entries).collect();
                prop_assert_eq!(entries, nodes.entries);
                let per_frame = (paclen.saturating_sub(7) / 21).max(1);
                for f in &frames {
                    prop_assert!(f.len() <= 7 + per_frame * 21);
                }
            }

            #[test]
            fn at_most_three_routes_best_first_never_to_self_and_within_bounds(
                steps in prop::collection::vec(any_step(), 0..40),
                max_destinations in 1usize..6,
            ) {
                let t = run(&steps, max_destinations, None);
                prop_assert!(t.destinations().count() <= max_destinations);
                for d in t.destinations() {
                    prop_assert_ne!(d.id, id("NJ7P"));
                    prop_assert!(d.routes().len() <= ROUTES_PER_DESTINATION);
                    prop_assert!(d.routes().windows(2).all(|w| w[0].quality >= w[1].quality));
                    for r in d.routes() {
                        prop_assert!(t.neighbors.contains_key(&r.via));
                        prop_assert_ne!(r.via.id, id("NJ7P"));
                    }
                    let vias: std::collections::BTreeSet<_> = d.routes().iter().map(|r| r.via).collect();
                    prop_assert_eq!(vias.len(), d.routes().len(), "one route per neighbor");
                }
                // A derated route may fall below the minimum quality; it
                // is kept, and not advertised.
                for f in t.nodes_for(1, 236) {
                    for e in Nodes::parse(&f).unwrap().entries {
                        prop_assert_ne!(e.destination, id("NJ7P"));
                        let best = t.best(e.destination).unwrap();
                        prop_assert!(best.quality.get() >= 10);
                        prop_assert!(e.quality.unwrap() <= best.quality);
                        prop_assert_eq!(e.best_neighbor, best.via.id);
                    }
                }
            }

            #[test]
            fn a_locked_destination_and_its_route_survive_everything(
                steps in prop::collection::vec(any_step(), 0..40),
                max_destinations in 1usize..4,
            ) {
                let locked = via("K1A", 1);
                let t = run(&steps, max_destinations, Some(locked));
                let d = t.find("K1A").expect("locked destination");
                prop_assert!(d.locked);
                let r = d.routes().iter().find(|r| r.via == locked).expect("locked route");
                prop_assert_eq!(r.quality, q(200));
                prop_assert_eq!(t.neighbors[&locked].quality, q(200));
            }

            #[test]
            fn an_active_destination_survives_everything(
                steps in prop::collection::vec(any_step(), 0..40),
                max_destinations in 1usize..4,
            ) {
                let mut steps = steps;
                steps.retain(|s| !matches!(s, Step::Active(i, false) if *i == id("K2B")));
                let mut t = run(&[], max_destinations, None);
                t.heard_nodes(via("K2B", 1), Port { quality: q(200), normalize: false }, &nodes(vec![]));
                t.set_active(id("K2B"), true);
                for step in &steps {
                    match step {
                        Step::Heard(from, normalize, nodes) => t.heard_nodes(
                            *from,
                            Port { quality: q(200), normalize: *normalize },
                            nodes,
                        ),
                        Step::Age => t.age(),
                        Step::LinkLost(via) => t.link_lost(*via),
                        Step::Active(id, active) => t.set_active(*id, *active),
                    }
                }
                prop_assert!(t.find("K2B").is_some());
            }
        }
    }

    /// The shape a neighbor's broadcast has: a node it reaches
    /// somewhere we cannot, beside its entry for us.
    #[test]
    fn a_node_behind_a_neighbor_is_learned_from_its_broadcast() {
        let mut t = table();
        let from = via("W1MV", 1);
        let port = Port {
            quality: q(200),
            normalize: false,
        };
        t.heard_nodes(
            from,
            port,
            &nodes(vec![entry("KA5D", "KA5D", 144), entry("NJ7P", "NJ7P", 192)]),
        );
        assert_eq!(
            qualities(&t, "KA5D"),
            vec![(from, 113)],
            "the far node is reachable through the neighbor that named it"
        );
        assert_eq!(
            t.hop(id("KA5D")).map(|h| h.via()),
            Some(from),
            "and the way to it is the way a circuit takes"
        );
    }

    #[test]
    fn a_nodes_broadcast_is_too_short_at_six_bytes_and_whole_at_seven() {
        assert_eq!(Nodes::parse(&[0xFF; 6]), Err(NodesError::TooShort(6)));
        assert_eq!(
            Nodes::parse(&[0x00; 6]),
            Err(NodesError::TooShort(6)),
            "shortness before the signature"
        );
        assert_eq!(
            Nodes::parse(b"\xFFNODE  "),
            Ok(Nodes {
                alias: alias("NODE"),
                entries: vec![],
            })
        );
    }
}
