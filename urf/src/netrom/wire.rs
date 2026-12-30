// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::num::NonZeroU16;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;

use crate::ax25::wire::{NeighborLinked, off_when_zero};
use crate::netrom::codec::header::Family;
use crate::netrom::routing::{self, Obsolescence, Quality, Word};
use crate::netrom::{Addresses, Alias};
use crate::packet::link::Attempt;
use crate::packet::wire::{
    Bounded, Malformed, Settings, duration, each, length, moment, octet, optional, port_name,
    reasons, required, span, time_left, wires,
};
use crate::station;
use crate::{port, time};

const TIMER_LEAST: Duration = Duration::from_secs(1);
pub const TIMER_MOST: Duration = Duration::from_secs(3600);
pub const IDLE_MOST: Duration = Duration::from_secs(86_400);

impl TryFrom<v1::netrom::Alias> for Alias {
    type Error = Malformed;

    fn try_from(alias: v1::netrom::Alias) -> Result<Self, Malformed> {
        Self::new(alias.alias.trim_end_matches(' '))
            .ok_or_else(|| Malformed::new("alias", format!("{:?} is not an alias", alias.alias)))
    }
}

impl From<Alias> for v1::netrom::Alias {
    fn from(alias: Alias) -> Self {
        Self { alias: alias.as_str().to_owned() }
    }
}

fn quality(field: &str, n: u32) -> Result<Quality, Malformed> {
    Quality::new(octet(field, n)?)
        .ok_or_else(|| Malformed::new(field, format!("{n} is not 1 to 255")))
}

pub use v1::netrom::OptionName;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address {
    pub node: station::Id,
    pub user: station::Id,
}

impl TryFrom<v1::netrom::Address> for Address {
    type Error = Malformed;

    fn try_from(address: v1::netrom::Address) -> Result<Self, Malformed> {
        Ok(Self { node: required(address.node, "node")?, user: required(address.user, "user")? })
    }
}

impl From<Address> for v1::netrom::Address {
    fn from(address: Address) -> Self {
        Self { node: Some(address.node.into()), user: Some(address.user.into()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Advertisement {
    pub alias: Alias,
    pub quality: Quality,
}

impl TryFrom<v1::netrom::Advertisement> for Advertisement {
    type Error = Malformed;

    fn try_from(advertisement: v1::netrom::Advertisement) -> Result<Self, Malformed> {
        Ok(Self {
            alias: required(advertisement.alias, "alias")?,
            quality: quality("quality", advertisement.quality)?,
        })
    }
}

impl From<Advertisement> for v1::netrom::Advertisement {
    fn from(advertisement: Advertisement) -> Self {
        Self {
            alias: Some(advertisement.alias.into()),
            quality: u32::from(advertisement.quality.get()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: station::Id,
    pub alias: Option<Alias>,
    pub addresses: BTreeSet<station::Id>,
}

impl Node {
    pub fn all_addresses(&self) -> Addresses {
        Addresses::new(self.id, self.addresses.clone())
    }
}

impl TryFrom<v1::netrom::Node> for Node {
    type Error = Malformed;

    fn try_from(node: v1::netrom::Node) -> Result<Self, Malformed> {
        Ok(Self {
            id: required(node.id, "id")?,
            alias: optional(node.alias, "alias")?,
            addresses: each(node.addresses, "addresses")?.into_iter().collect(),
        })
    }
}

impl From<Node> for v1::netrom::Node {
    fn from(node: Node) -> Self {
        Self {
            id: Some(node.id.into()),
            alias: node.alias.map(Into::into),
            addresses: node.addresses.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    Window(Bounded<1, 127>),
    T1(Duration),
    N2(Bounded<1, 31>),
    Busy(Duration),
    Idle(Option<Duration>),
    Paclen(Bounded<1, 65_535>),
    Stream(bool),
}

impl crate::packet::wire::Setting for Setting {
    type Name = OptionName;

    const STREAM: Self = Self::Stream(true);

    fn paclen(octets: NonZeroU16) -> Result<Self, Malformed> {
        Bounded::parse("paclen", octets.get().into()).map(Self::Paclen)
    }

    fn name(&self) -> Self::Name {
        use OptionName as N;
        match self {
            Self::Window(_) => N::Window,
            Self::T1(_) => N::T1,
            Self::N2(_) => N::N2,
            Self::Busy(_) => N::Busy,
            Self::Idle(_) => N::Idle,
            Self::Paclen(_) => N::Paclen,
            Self::Stream(_) => N::Stream,
        }
    }
}

impl TryFrom<v1::netrom::Option> for Setting {
    type Error = Malformed;

    fn try_from(option: v1::netrom::Option) -> Result<Self, Malformed> {
        use v1::netrom::option::Value as V;
        Ok(match option.value.ok_or_else(|| Malformed::absent("value"))? {
            V::Window(n) => Self::Window(Bounded::parse("window", n)?),
            V::T1(t) => Self::T1(duration("t1", t, TIMER_LEAST..=TIMER_MOST)?),
            V::N2(n) => Self::N2(Bounded::parse("n2", n)?),
            V::Busy(t) => Self::Busy(duration("busy", t, TIMER_LEAST..=TIMER_MOST)?),
            V::Idle(t) => Self::Idle(off_when_zero("idle", t, IDLE_MOST)?),
            V::Paclen(n) => Self::Paclen(Bounded::parse("paclen", n)?),
            V::Stream(on) => Self::Stream(on),
        })
    }
}

impl From<Setting> for v1::netrom::Option {
    fn from(setting: Setting) -> Self {
        use v1::netrom::option::Value as V;
        let value = match setting {
            Setting::Window(n) => V::Window(n.get()),
            Setting::T1(t) => V::T1(span(t)),
            Setting::N2(n) => V::N2(n.get()),
            Setting::Busy(t) => V::Busy(span(t)),
            Setting::Idle(t) => V::Idle(span(t.unwrap_or_default())),
            Setting::Paclen(n) => V::Paclen(n.get()),
            Setting::Stream(on) => V::Stream(on),
        };
        Self { value: Some(value) }
    }
}

pub const DATAGRAM_MOST: usize = 236;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientFamily(Family);

impl ClientFamily {
    pub const IP: Self = Self(Family::IP);

    pub fn new(family: u8, id: u8) -> Option<Self> {
        let family = Family { family, id };
        (family != Family::L3RTT && (family.family, family.id) != (0x00, 0x01))
            .then_some(Self(family))
    }

    pub fn family(self) -> Family {
        self.0
    }
}

impl PartialOrd for ClientFamily {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ClientFamily {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.0.family, self.0.id).cmp(&(other.0.family, other.0.id))
    }
}

impl ClientFamily {
    fn parse(field: &str, wire: Option<v1::netrom::Family>) -> Result<Self, Malformed> {
        let wire = wire.ok_or_else(|| Malformed::absent(field))?;
        let octets = || Ok::<_, Malformed>((octet("family", wire.family)?, octet("id", wire.id)?));
        let (family, id) = octets().map_err(|e| e.within(field))?;
        let family = Family { family, id };
        if family == Family::L3RTT || (family.family, family.id) == (0x00, 0x01) {
            return Err(Malformed::new(field, format!("{family} is the provider's")));
        }
        Ok(Self(family))
    }
}

impl From<ClientFamily> for v1::netrom::Family {
    fn from(family: ClientFamily) -> Self {
        Self { family: family.0.family.into(), id: family.0.id.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Families(BTreeSet<ClientFamily>);

impl Families {
    pub fn new(families: impl IntoIterator<Item = ClientFamily>) -> Option<Self> {
        let families: BTreeSet<_> = families.into_iter().collect();
        (!families.is_empty()).then_some(Self(families))
    }

    pub fn iter(&self) -> impl Iterator<Item = ClientFamily> + '_ {
        self.0.iter().copied()
    }

    fn parse(wire: Vec<v1::netrom::Family>) -> Result<Option<Self>, Malformed> {
        let mut families = BTreeSet::new();
        for (at, family) in wire.into_iter().enumerate() {
            let place = format!("families[{at}]");
            let family = ClientFamily::parse(&place, Some(family))?;
            if !families.insert(family) {
                return Err(Malformed::new(&place, format!("{} is listed twice", family.0)));
            }
        }
        Ok(Self::new(families))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Name {
    CallsOnly,
    Station { id: station::Id, advertise: Vec<Advertisement> },
    AnySsid(station::Callsign),
    Datagrams { node: station::Id, families: Families },
}

impl TryFrom<v1::netrom::Name> for Name {
    type Error = Malformed;

    fn try_from(name: v1::netrom::Name) -> Result<Self, Malformed> {
        let station: Option<station::Pattern> = optional(name.station, "station")?;
        let advertise: Vec<Advertisement> = each(name.advertise, "advertise")?;
        let families = Families::parse(name.families)?;
        Self::named(station, advertise, families)
    }
}

impl Name {
    fn named(
        station: Option<station::Pattern>,
        advertise: Vec<Advertisement>,
        families: Option<Families>,
    ) -> Result<Self, Malformed> {
        match station {
            Some(station::Pattern { callsign, ssid: Some(ssid) }) => {
                Self::at(station::Id::new(callsign, ssid), advertise, families)
            }
            Some(station::Pattern { callsign, ssid: None }) => {
                bare(Self::AnySsid(callsign), "the SSID is open", &advertise, families.as_ref())
            }
            None => bare(Self::CallsOnly, "the name has no station", &advertise, families.as_ref()),
        }
    }
}

impl Name {
    fn at(
        id: station::Id,
        advertise: Vec<Advertisement>,
        families: Option<Families>,
    ) -> Result<Self, Malformed> {
        match families {
            Some(_) if !advertise.is_empty() => {
                Err(Malformed::new("advertise", "the name lists families"))
            }
            Some(families) => Ok(Self::Datagrams { node: id, families }),
            None => Ok(Self::Station { id, advertise }),
        }
    }

    fn offers(self) -> (Vec<Advertisement>, Vec<v1::netrom::Family>) {
        match self {
            Self::Station { advertise, .. } => (advertise, Vec::new()),
            Self::Datagrams { families, .. } => (Vec::new(), wires(families.0)),
            Self::CallsOnly | Self::AnySsid(_) => (Vec::new(), Vec::new()),
        }
    }

    pub fn whole_address(&self) -> Option<station::Id> {
        match self {
            Self::Station { id, .. } | Self::Datagrams { node: id, .. } => Some(*id),
            Self::CallsOnly | Self::AnySsid(_) => None,
        }
    }

    pub fn is_at(&self, addresses: &Addresses) -> bool {
        match self {
            Self::CallsOnly => true,
            Self::Station { id, .. } => addresses.contains(*id),
            Self::AnySsid(callsign) => {
                addresses.any_matches(station::Pattern { callsign: *callsign, ssid: None })
            }
            Self::Datagrams { node, .. } => *node == addresses.node(),
        }
    }

    pub fn station(&self) -> Option<station::Pattern> {
        match self {
            Self::CallsOnly => None,
            Self::Station { id, .. } | Self::Datagrams { node: id, .. } => Some((*id).into()),
            Self::AnySsid(callsign) => Some(station::Pattern { callsign: *callsign, ssid: None }),
        }
    }
}

fn bare(
    name: Name,
    why: &str,
    advertise: &[Advertisement],
    families: Option<&Families>,
) -> Result<Name, Malformed> {
    if families.is_some() {
        return Err(Malformed::new("families", why));
    }
    if advertise.is_empty() { Ok(name) } else { Err(Malformed::new("advertise", why)) }
}

impl From<Name> for v1::netrom::Name {
    fn from(name: Name) -> Self {
        let station = name.station().map(Into::into);
        let (advertise, families) = name.offers();
        Self { station, advertise: wires(advertise), families }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Send {
    pub source: station::Id,
    pub destination: station::Id,
    pub family: ClientFamily,
    pub info: Bytes,
}

impl TryFrom<v1::netrom::Send> for Send {
    type Error = Malformed;

    fn try_from(send: v1::netrom::Send) -> Result<Self, Malformed> {
        if send.info.len() > DATAGRAM_MOST {
            let why =
                format!("{} bytes is more than the {DATAGRAM_MOST} of a datagram", send.info.len());
            return Err(Malformed::new("info", why));
        }
        Ok(Self {
            source: required(send.source, "source")?,
            destination: required(send.destination, "destination")?,
            family: ClientFamily::parse("family", send.family)?,
            info: send.info,
        })
    }
}

impl From<Send> for v1::netrom::Send {
    fn from(send: Send) -> Self {
        Self {
            source: Some(send.source.into()),
            destination: Some(send.destination.into()),
            family: Some(send.family.into()),
            info: send.info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub at: jiff::Timestamp,
    pub source: station::Id,
    pub destination: station::Id,
    pub family: ClientFamily,
    pub info: Bytes,
}

impl TryFrom<v1::netrom::Received> for Received {
    type Error = Malformed;

    fn try_from(received: v1::netrom::Received) -> Result<Self, Malformed> {
        Ok(Self {
            at: moment("at", received.at)?,
            source: required(received.source, "source")?,
            destination: required(received.destination, "destination")?,
            family: ClientFamily::parse("family", received.family)?,
            info: received.info,
        })
    }
}

impl From<Received> for v1::netrom::Received {
    fn from(received: Received) -> Self {
        Self {
            at: Some(time::wire_timestamp(received.at)),
            source: Some(received.source.into()),
            destination: Some(received.destination.into()),
            family: Some(received.family.into()),
            info: received.info,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstHop {
    pub neighbor: station::Id,
    pub port: Option<port::Name>,
}

impl TryFrom<v1::netrom::FirstHop> for FirstHop {
    type Error = Malformed;

    fn try_from(hop: v1::netrom::FirstHop) -> Result<Self, Malformed> {
        Ok(Self {
            neighbor: required(hop.neighbor, "neighbor")?,
            port: hop.port.map(|port| port_name("port", &port)).transpose()?,
        })
    }
}

impl From<FirstHop> for v1::netrom::FirstHop {
    fn from(hop: FirstHop) -> Self {
        Self { neighbor: Some(hop.neighbor.into()), port: hop.port.map(String::from) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Called {
    Node(station::Id),
    Alias(Alias),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dial {
    pub destination: Called,
    pub user: station::Id,
    pub through: Option<FirstHop>,
    pub options: Settings<Setting>,
}

impl TryFrom<v1::netrom::Dial> for Dial {
    type Error = Malformed;

    fn try_from(dial: v1::netrom::Dial) -> Result<Self, Malformed> {
        use v1::netrom::dial::Destination as D;
        let destination = match dial.destination.ok_or_else(|| Malformed::absent("destination"))? {
            D::Node(node) => Called::Node(required(Some(node), "node")?),
            D::Alias(alias) => Called::Alias(required(Some(alias), "alias")?),
        };
        Ok(Self {
            destination,
            user: required(dial.user, "user")?,
            through: optional(dial.through, "through")?,
            options: Settings::parse("options", dial.options)?,
        })
    }
}

impl From<Dial> for v1::netrom::Dial {
    fn from(dial: Dial) -> Self {
        use v1::netrom::dial::Destination as D;
        let destination = match dial.destination {
            Called::Node(node) => D::Node(node.into()),
            Called::Alias(alias) => D::Alias(alias.into()),
        };
        Self {
            destination: Some(destination),
            user: Some(dial.user.into()),
            through: dial.through.map(Into::into),
            options: dial.options.wire(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Linked(NeighborLinked),
    Attempt(Attempt),
}

impl TryFrom<v1::netrom::Progress> for Progress {
    type Error = Malformed;

    fn try_from(progress: v1::netrom::Progress) -> Result<Self, Malformed> {
        use v1::netrom::progress::Progress as P;
        Ok(match progress.progress.ok_or_else(|| Malformed::absent("progress"))? {
            P::Linked(linked) => Self::Linked(required(Some(linked), "linked")?),
            P::Attempt(attempt) => Self::Attempt(attempt.into()),
        })
    }
}

impl From<Progress> for v1::netrom::Progress {
    fn from(progress: Progress) -> Self {
        use v1::netrom::progress::Progress as P;
        let progress = match progress {
            Progress::Linked(linked) => P::Linked(linked.into()),
            Progress::Attempt(attempt) => P::Attempt(attempt.into()),
        };
        Self { progress: Some(progress) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub remote: Address,
    pub local: station::Id,
    pub window: u32,
    pub through: NeighborLinked,
}

impl TryFrom<v1::netrom::Caller> for Caller {
    type Error = Malformed;

    fn try_from(caller: v1::netrom::Caller) -> Result<Self, Malformed> {
        Ok(Self {
            remote: required(caller.remote, "remote")?,
            local: required(caller.local, "local")?,
            window: caller.window,
            through: required(caller.through, "through")?,
        })
    }
}

impl From<Caller> for v1::netrom::Caller {
    fn from(caller: Caller) -> Self {
        Self {
            remote: Some(caller.remote.into()),
            local: Some(caller.local.into()),
            window: caller.window,
            through: Some(caller.through.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Established {
    pub remote: Address,
    pub local: Address,
    pub window: u32,
    pub largest_packet: u32,
    pub through: NeighborLinked,
}

impl TryFrom<v1::netrom::Established> for Established {
    type Error = Malformed;

    fn try_from(established: v1::netrom::Established) -> Result<Self, Malformed> {
        Ok(Self {
            remote: required(established.remote, "remote")?,
            local: required(established.local, "local")?,
            window: established.window,
            largest_packet: established.largest_packet,
            through: required(established.through, "through")?,
        })
    }
}

impl From<Established> for v1::netrom::Established {
    fn from(established: Established) -> Self {
        Self {
            remote: Some(established.remote.into()),
            local: Some(established.local.into()),
            window: established.window,
            largest_packet: established.largest_packet,
            through: Some(established.through.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallStatus {
    pub t1_left: Option<Duration>,
    pub t2_left: Option<Duration>,
    pub busy_left: Option<Duration>,
    pub idle_left: Option<Duration>,
    pub tries: u32,
}

impl TryFrom<v1::netrom::CallStatus> for CallStatus {
    type Error = Malformed;

    fn try_from(status: v1::netrom::CallStatus) -> Result<Self, Malformed> {
        Ok(Self {
            t1_left: time_left("t1_left", status.t1_left)?,
            t2_left: time_left("t2_left", status.t2_left)?,
            busy_left: time_left("busy_left", status.busy_left)?,
            idle_left: time_left("idle_left", status.idle_left)?,
            tries: status.tries,
        })
    }
}

impl From<CallStatus> for v1::netrom::CallStatus {
    fn from(status: CallStatus) -> Self {
        Self {
            t1_left: status.t1_left.map(span),
            t2_left: status.t2_left.map(span),
            busy_left: status.busy_left.map(span),
            idle_left: status.idle_left.map(span),
            tries: status.tries,
        }
    }
}

reasons! {
    NotConnected = v1::netrom::not_connected::Reason {
        Refused = "busy",
        TimedOut = "timed out",
    }
    Ended = v1::netrom::ended::Reason {
        Disconnected = "disconnected",
        TimedOut = "timed out",
        Reset = "reset",
        Shutdown = "shut down",
        ShutdownUnacknowledged = "shut down, unacknowledged",
    }
    Lost = v1::netrom::lost::Reason {
        Reassembly = "reassembly failed",
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NeighborSettings {
    pub quality: Option<Quality>,
    pub inp3: Option<Inp3Settings>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Inp3Settings {
    pub negative_limit: NegativeLimit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NegativeLimit(Option<Duration>);

impl NegativeLimit {
    pub const NONE: Self = Self(None);

    pub fn after(limit: Duration) -> Option<Self> {
        (!limit.is_zero()).then_some(Self(Some(limit)))
    }

    pub fn get(self) -> Option<Duration> {
        self.0
    }

    pub fn unless_default(self) -> Option<Self> {
        (self != Self::default()).then_some(self)
    }
}

impl Default for NegativeLimit {
    fn default() -> Self {
        Self(Some(Duration::from_secs(10)))
    }
}

impl TryFrom<v1::netrom::Inp3Settings> for Inp3Settings {
    type Error = Malformed;

    fn try_from(settings: v1::netrom::Inp3Settings) -> Result<Self, Malformed> {
        use v1::netrom::inp3_settings::NegativeLimit as Limit;
        const FIELD: &str = "inp3.negative_limit";
        let negative_limit = match settings.negative_limit {
            None => NegativeLimit::default(),
            Some(Limit::None(v1::netrom::NoLimit {})) => NegativeLimit::NONE,
            Some(Limit::Within(limit)) => NegativeLimit::after(length(FIELD, Some(limit))?)
                .ok_or_else(|| Malformed::new(FIELD, "a time more than zero is expected"))?,
        };
        Ok(Self { negative_limit })
    }
}

impl From<Inp3Settings> for v1::netrom::Inp3Settings {
    fn from(settings: Inp3Settings) -> Self {
        use v1::netrom::inp3_settings::NegativeLimit as Limit;
        let limit = match settings.negative_limit.get() {
            None => Limit::None(v1::netrom::NoLimit {}),
            Some(limit) => Limit::Within(span(limit)),
        };
        Self { negative_limit: Some(limit) }
    }
}

impl TryFrom<v1::netrom::NeighborSettings> for NeighborSettings {
    type Error = Malformed;

    fn try_from(settings: v1::netrom::NeighborSettings) -> Result<Self, Malformed> {
        Ok(Self {
            quality: settings.quality.map(|n| quality("quality", n)).transpose()?,
            inp3: settings.inp3.map(Inp3Settings::try_from).transpose()?,
        })
    }
}

impl From<NeighborSettings> for v1::netrom::NeighborSettings {
    fn from(settings: NeighborSettings) -> Self {
        Self {
            quality: settings.quality.map(|worth| u32::from(worth.get())),
            inp3: settings.inp3.map(Into::into),
        }
    }
}

fn obsolescence(nodes: v1::netrom::NodesRoute) -> Result<Obsolescence, Malformed> {
    use v1::netrom::nodes_route::Obsolescence as O;
    match nodes.obsolescence.ok_or_else(|| Malformed::absent("nodes.obsolescence"))? {
        O::Locked(v1::netrom::Locked {}) => Ok(Obsolescence::Locked),
        O::Count(n) => Obsolescence::count(octet("nodes.count", n)?)
            .ok_or_else(|| Malformed::new("nodes.count", format!("{n} is not 1 to 255"))),
    }
}

impl From<Obsolescence> for v1::netrom::NodesRoute {
    fn from(obsolescence: Obsolescence) -> Self {
        use v1::netrom::nodes_route::Obsolescence as O;
        let obsolescence = match obsolescence {
            Obsolescence::Locked => O::Locked(v1::netrom::Locked {}),
            Obsolescence::Count(left) => O::Count(left.get().into()),
        };
        Self { obsolescence: Some(obsolescence) }
    }
}

impl TryFrom<v1::netrom::Destination> for routing::Destination {
    type Error = Malformed;

    fn try_from(destination: v1::netrom::Destination) -> Result<Self, Malformed> {
        use v1::netrom::destination::Learned as L;
        let word = match destination.learned.ok_or_else(|| Malformed::absent("learned"))? {
            L::Nodes(nodes) => Word::Netrom { obsolescence: obsolescence(nodes)? },
            L::Inp3(inp3) => Word::Inp3 {
                hops: octet("inp3.hops", inp3.hops)?,
                rtt: length("inp3.trip", inp3.trip)?,
            },
        };
        Ok(Self {
            station: required(destination.node, "node")?,
            aliases: each(destination.aliases, "aliases")?,
            neighbor: required(destination.neighbor, "neighbor")?,
            quality: quality("quality", destination.quality)?,
            word,
            port: port_name("port", &destination.port)?,
        })
    }
}

impl From<routing::Destination> for v1::netrom::Destination {
    fn from(destination: routing::Destination) -> Self {
        use v1::netrom::destination::Learned as L;
        let learned = match destination.word {
            Word::Netrom { obsolescence } => L::Nodes(obsolescence.into()),
            Word::Inp3 { hops, rtt } => {
                L::Inp3(v1::netrom::Inp3Route { hops: u32::from(hops), trip: Some(span(rtt)) })
            }
        };
        Self {
            node: Some(destination.station.into()),
            aliases: wires(destination.aliases),
            neighbor: Some(destination.neighbor.into()),
            quality: u32::from(destination.quality.get()),
            port: destination.port.into(),
            learned: Some(learned),
        }
    }
}
