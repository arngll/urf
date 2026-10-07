// SPDX-License-Identifier: ISC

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
use winnow::error::{FromExternalError, ParserError};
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

    /// The most a route learned from a neighbor is worth: a route
    /// told as the best there is came through that neighbor, so it
    /// is taken one under, and a minimum quality of 255 admits only
    /// a node's own.
    pub const RELAYED_MAX: Self = Self(NonZeroU8::new(254).unwrap());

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

/// What an alias may hold: printable ASCII up to `z`.
const ALIAS_BYTES: std::ops::RangeInclusive<u8> = 0x20..=0x7A;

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
            if !ALIAS_BYTES.contains(b) {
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

/// Six bytes that are not an alias.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not an alias")]
pub struct InvalidAlias;

impl TryFrom<[u8; 6]> for Alias {
    type Error = InvalidAlias;

    fn try_from(bytes: [u8; 6]) -> Result<Self, Self::Error> {
        if bytes.iter().all(|b| ALIAS_BYTES.contains(b)) {
            // An alias is uppercase, as `new` makes it.
            Ok(Self(bytes.map(|b| b.to_ascii_uppercase())))
        } else {
            Err(InvalidAlias)
        }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NodesError {
    /// Too short even for the signature and the alias.
    #[error("NODES broadcast too short: {0} bytes")]
    TooShort(usize),
    /// The first byte is not 0xFF.
    #[error("not a NODES broadcast: first byte 0x{0:02X}")]
    NotNodes(u8),
    /// The broadcast's own alias is not one.
    #[error("NODES broadcast alias is not an alias")]
    Alias,
}

impl<'a> FromExternalError<Input<'a>, NodesError> for NodesError {
    fn from_external_error(_: &Input<'a>, error: NodesError) -> Self {
        error
    }
}

/// A broadcast's alias, once its first byte says it is one.
fn header((signature, alias): (u8, [u8; 6])) -> Result<Alias, NodesError> {
    if signature != NODES_SIGNATURE {
        return Err(NodesError::NotNodes(signature));
    }
    Alias::try_from(alias).map_err(|InvalidAlias| NodesError::Alias)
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
/// An entry's alias, or `None` for six bytes that are not one.
fn alias(input: &mut Input<'_>) -> Result<Option<Alias>, NodesError> {
    wire::array::<6, _>
        .map(|bytes| Alias::try_from(bytes).ok())
        .parse_next(input)
}

fn node(input: &mut Input<'_>) -> Result<Option<station::Id>, NodesError> {
    token::take(7usize)
        .map(|bytes| {
            NodeAddress::parser::<header::DecodeError>(&mut Input::new(bytes))
                .ok()
                .map(|node| node.id())
        })
        .parse_next(input)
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
        (
            (binary::u8, wire::array::<6, _>).try_map(header),
            repeat(0.., NodesEntry::parser).fold(Vec::new, |mut entries, entry| {
                entries.extend(entry);
                entries
            }),
        )
            .map(|(alias, entries)| Self { alias, entries })
            .parse_next(input)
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
    /// the quality; `None`, the bytes read, for one whose callsigns or
    /// alias do not decode.
    fn parser(input: &mut Input<'_>) -> Result<Option<Self>, NodesError> {
        (node, alias, node, binary::u8)
            .map(Self::from_parts)
            .parse_next(input)
    }

    /// An entry from what was read, or `None` when a callsign or the
    /// alias did not decode.
    fn from_parts(
        (destination, alias, best_neighbor, quality): (
            Option<station::Id>,
            Option<Alias>,
            Option<station::Id>,
            u8,
        ),
    ) -> Option<Self> {
        Some(Self {
            destination: destination?,
            alias: alias?,
            best_neighbor: best_neighbor?,
            quality: Quality::new(quality),
        })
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

impl Peer {
    /// The transport time moved by `change` (in 10 ms), kept within 1
    /// to 60000; returns how far it moved.
    fn move_transport(&mut self, change: i32) -> i32 {
        let before = self.transport;
        self.transport = u16::try_from((i32::from(before) + change).clamp(1, 60_000)).unwrap_or(1);
        i32::from(self.transport) - i32::from(before)
    }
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

    /// The transport time to `via` moved by `change` (in 10 ms), kept
    /// within 1 to 60000: every INP3 route through it moves as far as
    /// it did (LinBPQ's UpdateTTforRoute).
    pub fn transport_changed(&mut self, via: Via<P>, change: i32) {
        let Some(peer) = self.neighbors.get_mut(&via).and_then(|n| n.inp3.as_mut()) else {
            return;
        };
        let applied = peer.move_transport(change);
        self.move_routes_through(via, applied);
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
                told.saturating_sub(time.ticks()) >= 3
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
mod tests;
