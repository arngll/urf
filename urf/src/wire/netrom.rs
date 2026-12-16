// SPDX-License-Identifier: ISC

use std::time::Duration;

use packet_api::v1;

use super::ax25::{NeighborLinked, off_when_zero};
use super::link::Attempt;
use super::{
    Bounded, Malformed, Settings, duration, each, length, octet, optional, port_name, reasons,
    required, span, wires,
};
use crate::types::netrom::Alias;
use crate::types::netrom::routing::{self, Quality, Word};
use crate::types::{port, station};

const TIMER_LEAST: Duration = Duration::from_secs(1);
const TIMER_MOST: Duration = Duration::from_secs(3600);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    pub callsign: station::Id,
    pub alias: Option<Alias>,
}

impl TryFrom<v1::netrom::Node> for Node {
    type Error = Malformed;

    fn try_from(node: v1::netrom::Node) -> Result<Self, Malformed> {
        Ok(Self {
            callsign: required(node.callsign, "callsign")?,
            alias: optional(node.alias, "alias")?,
        })
    }
}

impl From<Node> for v1::netrom::Node {
    fn from(node: Node) -> Self {
        Self { callsign: Some(node.callsign.into()), alias: node.alias.map(Into::into) }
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
}

impl super::Setting for Setting {
    type Name = OptionName;

    fn name(&self) -> Self::Name {
        use OptionName as N;
        match self {
            Self::Window(_) => N::Window,
            Self::T1(_) => N::T1,
            Self::N2(_) => N::N2,
            Self::Busy(_) => N::Busy,
            Self::Idle(_) => N::Idle,
            Self::Paclen(_) => N::Paclen,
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
            V::Idle(t) => Self::Idle(off_when_zero("idle", t)?),
            V::Paclen(n) => Self::Paclen(Bounded::parse("paclen", n)?),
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
        };
        Self { value: Some(value) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Name {
    Station { id: station::Id, advertise: Vec<Advertisement> },
    AnySsid(station::Callsign),
}

impl TryFrom<v1::netrom::Name> for Name {
    type Error = Malformed;

    fn try_from(name: v1::netrom::Name) -> Result<Self, Malformed> {
        let station: station::Pattern = required(name.station, "station")?;
        let advertise: Vec<Advertisement> = each(name.advertise, "advertise")?;
        match station.ssid {
            Some(ssid) => {
                Ok(Self::Station { id: station::Id::new(station.callsign, ssid), advertise })
            }
            None if advertise.is_empty() => Ok(Self::AnySsid(station.callsign)),
            None => Err(Malformed::new("advertise", "the SSID is open")),
        }
    }
}

impl From<Name> for v1::netrom::Name {
    fn from(name: Name) -> Self {
        let (station, advertise) = match name {
            Name::Station { id, advertise } => (id.into(), advertise),
            Name::AnySsid(callsign) => (station::Pattern { callsign, ssid: None }, Vec::new()),
        };
        Self { station: Some(station.into()), advertise: wires(advertise) }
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
    pub ssid: Option<station::Ssid>,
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
            ssid: dial.ssid.map(super::ax25::ssid).transpose()?,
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
            ssid: dial.ssid.map(super::ax25::ssid_number),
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
    pub inp3: bool,
}

impl TryFrom<v1::netrom::NeighborSettings> for NeighborSettings {
    type Error = Malformed;

    fn try_from(settings: v1::netrom::NeighborSettings) -> Result<Self, Malformed> {
        Ok(Self {
            quality: settings.quality.map(|n| quality("quality", n)).transpose()?,
            inp3: settings.inp3,
        })
    }
}

impl From<NeighborSettings> for v1::netrom::NeighborSettings {
    fn from(settings: NeighborSettings) -> Self {
        Self { quality: settings.quality.map(|worth| u32::from(worth.get())), inp3: settings.inp3 }
    }
}

impl TryFrom<v1::netrom::Destination> for routing::Destination {
    type Error = Malformed;

    fn try_from(destination: v1::netrom::Destination) -> Result<Self, Malformed> {
        use v1::netrom::destination::Learned as L;
        let word = match destination.learned.ok_or_else(|| Malformed::absent("learned"))? {
            L::Nodes(nodes) => {
                Word::Netrom { obsolescence: octet("nodes.obsolescence", nodes.obsolescence)? }
            }
            L::Inp3(inp3) => Word::Inp3 {
                hops: octet("inp3.hops", inp3.hops)?,
                rtt: length("inp3.trip", inp3.trip)?,
            },
        };
        Ok(Self {
            station: required(destination.node, "node")?,
            alias: optional(destination.alias, "alias")?,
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
            Word::Netrom { obsolescence } => {
                L::Nodes(v1::netrom::NodesRoute { obsolescence: u32::from(obsolescence) })
            }
            Word::Inp3 { hops, rtt } => {
                L::Inp3(v1::netrom::Inp3Route { hops: u32::from(hops), trip: Some(span(rtt)) })
            }
        };
        Self {
            node: Some(destination.station.into()),
            alias: destination.alias.map(Into::into),
            neighbor: Some(destination.neighbor.into()),
            quality: u32::from(destination.quality.get()),
            port: destination.port.into(),
            learned: Some(learned),
        }
    }
}
