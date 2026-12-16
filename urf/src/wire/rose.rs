// SPDX-License-Identifier: ISC

use std::time::Duration;

use packet_api::v1;

use super::ax25::{NeighborLinked, off_when_zero};
use super::{
    Bounded, Malformed, Settings, Via, duration, octet, optional, port_name, reasons, required,
    span,
};
use crate::types::rose::{Address, Digit};
use crate::types::{port, station};

pub type Path = Via<6>;

const DNIC_DIGITS: usize = 4;
const TIMER_LEAST: Duration = Duration::from_secs(1);
const TIMER_MOST: Duration = Duration::from_secs(3600);

impl TryFrom<v1::rose::Address> for Address {
    type Error = Malformed;

    fn try_from(address: v1::rose::Address) -> Result<Self, Malformed> {
        Ok(Self::from_parts(digits("dnic", &address.dnic)?, digits("number", &address.number)?))
    }
}

fn digits<const N: usize>(field: &str, text: &str) -> Result<[Digit; N], Malformed> {
    let refused = || Malformed::new(field, format!("{text:?} is not {N} digits"));
    let digits: Vec<Digit> =
        text.bytes().map(Digit::of_ascii).collect::<Option<_>>().ok_or_else(refused)?;
    digits.try_into().map_err(|_| refused())
}

impl From<Address> for v1::rose::Address {
    fn from(address: Address) -> Self {
        let digits = address.digits();
        let (dnic, number) = digits.split_at(DNIC_DIGITS);
        Self { dnic: dnic.to_owned(), number: number.to_owned() }
    }
}

pub use v1::rose::OptionName;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Station {
    pub address: Address,
    pub callsign: station::Id,
}

impl TryFrom<v1::rose::Station> for Station {
    type Error = Malformed;

    fn try_from(station: v1::rose::Station) -> Result<Self, Malformed> {
        Ok(Self {
            address: required(station.address, "address")?,
            callsign: required(station.callsign, "callsign")?,
        })
    }
}

impl From<Station> for v1::rose::Station {
    fn from(station: Station) -> Self {
        Self { address: Some(station.address.into()), callsign: Some(station.callsign.into()) }
    }
}

impl TryFrom<v1::rose::Name> for Station {
    type Error = Malformed;

    fn try_from(name: v1::rose::Name) -> Result<Self, Malformed> {
        Ok(Self {
            address: required(name.address, "address")?,
            callsign: required(name.callsign, "callsign")?,
        })
    }
}

impl From<Station> for v1::rose::Name {
    fn from(name: Station) -> Self {
        Self { address: Some(name.address.into()), callsign: Some(name.callsign.into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub callsign: station::Id,
    pub address: Address,
    pub coverage: Vec<Address>,
}

impl TryFrom<v1::rose::Node> for Node {
    type Error = Malformed;

    fn try_from(node: v1::rose::Node) -> Result<Self, Malformed> {
        let callsign = required(node.callsign, "callsign")?;
        let mut addresses = super::each(node.addresses, "addresses")?.into_iter();
        let address = addresses.next().ok_or_else(|| Malformed::absent("addresses"))?;
        Ok(Self { callsign, address, coverage: addresses.collect() })
    }
}

impl From<Node> for v1::rose::Node {
    fn from(node: Node) -> Self {
        let addresses = std::iter::once(node.address).chain(node.coverage);
        Self { callsign: Some(node.callsign.into()), addresses: super::wires(addresses) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub prefix: Address,
    pub digits: Bounded<0, 10>,
    pub neighbor: station::Id,
    pub port: port::Name,
}

impl TryFrom<v1::rose::Route> for Route {
    type Error = Malformed;

    fn try_from(route: v1::rose::Route) -> Result<Self, Malformed> {
        Ok(Self {
            prefix: required(route.prefix, "prefix")?,
            digits: Bounded::parse("digits", route.digits)?,
            neighbor: required(route.neighbor, "neighbor")?,
            port: port_name("port", &route.port)?,
        })
    }
}

impl From<Route> for v1::rose::Route {
    fn from(route: Route) -> Self {
        Self {
            prefix: Some(route.prefix.into()),
            digits: route.digits.get(),
            neighbor: Some(route.neighbor.into()),
            port: route.port.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    T1(Duration),
    T2(Duration),
    T3(Duration),
    Idle(Option<Duration>),
    Paclen(Bounded<1, 65_535>),
}

impl super::Setting for Setting {
    type Name = OptionName;

    fn name(&self) -> Self::Name {
        use OptionName as N;
        match self {
            Self::T1(_) => N::T1,
            Self::T2(_) => N::T2,
            Self::T3(_) => N::T3,
            Self::Idle(_) => N::Idle,
            Self::Paclen(_) => N::Paclen,
        }
    }
}

impl TryFrom<v1::rose::Option> for Setting {
    type Error = Malformed;

    fn try_from(option: v1::rose::Option) -> Result<Self, Malformed> {
        use v1::rose::option::Value as V;
        let timer = |field, t| duration(field, t, TIMER_LEAST..=TIMER_MOST);
        Ok(match option.value.ok_or_else(|| Malformed::absent("value"))? {
            V::T1(t) => Self::T1(timer("t1", t)?),
            V::T2(t) => Self::T2(timer("t2", t)?),
            V::T3(t) => Self::T3(timer("t3", t)?),
            V::Idle(t) => Self::Idle(off_when_zero("idle", t)?),
            V::Paclen(n) => Self::Paclen(Bounded::parse("paclen", n)?),
        })
    }
}

impl From<Setting> for v1::rose::Option {
    fn from(setting: Setting) -> Self {
        use v1::rose::option::Value as V;
        let value = match setting {
            Setting::T1(t) => V::T1(span(t)),
            Setting::T2(t) => V::T2(span(t)),
            Setting::T3(t) => V::T3(span(t)),
            Setting::Idle(t) => V::Idle(span(t.unwrap_or_default())),
            Setting::Paclen(n) => V::Paclen(n.get()),
        };
        Self { value: Some(value) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dial {
    pub destination: Address,
    pub called: Option<station::Id>,
    pub user: station::Id,
    pub via: Path,
    pub options: Settings<Setting>,
}

impl TryFrom<v1::rose::Dial> for Dial {
    type Error = Malformed;

    fn try_from(dial: v1::rose::Dial) -> Result<Self, Malformed> {
        Ok(Self {
            destination: required(dial.destination, "destination")?,
            called: optional(dial.called, "called")?,
            user: required(dial.user, "user")?,
            via: Path::parse("via", dial.via)?,
            options: Settings::parse("options", dial.options)?,
        })
    }
}

impl From<Dial> for v1::rose::Dial {
    fn from(dial: Dial) -> Self {
        Self {
            destination: Some(dial.destination.into()),
            called: dial.called.map(Into::into),
            user: Some(dial.user.into()),
            via: dial.via.wire(),
            options: dial.options.wire(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Linked(NeighborLinked),
}

impl TryFrom<v1::rose::Progress> for Progress {
    type Error = Malformed;

    fn try_from(progress: v1::rose::Progress) -> Result<Self, Malformed> {
        use v1::rose::progress::Progress as P;
        let P::Linked(linked) = progress.progress.ok_or_else(|| Malformed::absent("progress"))?;
        Ok(Self::Linked(required(Some(linked), "linked")?))
    }
}

impl From<Progress> for v1::rose::Progress {
    fn from(progress: Progress) -> Self {
        let Progress::Linked(linked) = progress;
        Self { progress: Some(v1::rose::progress::Progress::Linked(linked.into())) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub remote: Station,
    pub local: Station,
    pub via: Path,
    pub through: NeighborLinked,
}

impl TryFrom<v1::rose::Caller> for Caller {
    type Error = Malformed;

    fn try_from(caller: v1::rose::Caller) -> Result<Self, Malformed> {
        Ok(Self {
            remote: required(caller.remote, "remote")?,
            local: required(caller.local, "local")?,
            via: Path::parse("via", caller.via)?,
            through: required(caller.through, "through")?,
        })
    }
}

impl From<Caller> for v1::rose::Caller {
    fn from(caller: Caller) -> Self {
        Self {
            remote: Some(caller.remote.into()),
            local: Some(caller.local.into()),
            via: caller.via.wire(),
            through: Some(caller.through.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Established {
    pub remote: Station,
    pub local: Station,
    pub lci: u32,
    pub largest_packet: u32,
    pub through: NeighborLinked,
}

impl TryFrom<v1::rose::Established> for Established {
    type Error = Malformed;

    fn try_from(established: v1::rose::Established) -> Result<Self, Malformed> {
        Ok(Self {
            remote: required(established.remote, "remote")?,
            local: required(established.local, "local")?,
            lci: established.lci,
            largest_packet: established.largest_packet,
            through: required(established.through, "through")?,
        })
    }
}

impl From<Established> for v1::rose::Established {
    fn from(established: Established) -> Self {
        Self {
            remote: Some(established.remote.into()),
            local: Some(established.local.into()),
            lci: established.lci,
            largest_packet: established.largest_packet,
            through: Some(established.through.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cause {
    pub cause: u8,
    pub diagnostic: u8,
}

impl Cause {
    fn parse(cause: u32, diagnostic: u32) -> Result<Self, Malformed> {
        Ok(Self { cause: octet("cause", cause)?, diagnostic: octet("diagnostic", diagnostic)? })
    }
}

impl std::fmt::Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cause {} diagnostic {}", self.cause, self.diagnostic)
    }
}

impl TryFrom<v1::rose::Clear> for Cause {
    type Error = Malformed;

    fn try_from(clear: v1::rose::Clear) -> Result<Self, Malformed> {
        Self::parse(clear.cause, clear.diagnostic)
    }
}

impl From<Cause> for v1::rose::Clear {
    fn from(clear: Cause) -> Self {
        Self { cause: u32::from(clear.cause), diagnostic: u32::from(clear.diagnostic) }
    }
}

impl TryFrom<v1::rose::Restarted> for Cause {
    type Error = Malformed;

    fn try_from(reset: v1::rose::Restarted) -> Result<Self, Malformed> {
        Self::parse(reset.cause, reset.diagnostic)
    }
}

impl From<Cause> for v1::rose::Restarted {
    fn from(reset: Cause) -> Self {
        Self { cause: u32::from(reset.cause), diagnostic: u32::from(reset.diagnostic) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleared {
    pub cause: Cause,
    pub local: bool,
    pub failed_at: Option<Station>,
}

impl std::fmt::Display for Cleared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cleared, {}", self.cause)
    }
}

impl TryFrom<v1::rose::Cleared> for Cleared {
    type Error = Malformed;

    fn try_from(cleared: v1::rose::Cleared) -> Result<Self, Malformed> {
        Ok(Self {
            cause: Cause::parse(cleared.cause, cleared.diagnostic)?,
            local: cleared.local,
            failed_at: optional(cleared.failed_at, "failed_at")?,
        })
    }
}

impl From<Cleared> for v1::rose::Cleared {
    fn from(cleared: Cleared) -> Self {
        Self {
            cause: u32::from(cleared.cause.cause),
            diagnostic: u32::from(cleared.cause.diagnostic),
            local: cleared.local,
            failed_at: cleared.failed_at.map(Into::into),
        }
    }
}

reasons! {
    Lost = v1::rose::lost::Reason {
        Reassembly = "reassembly failed",
    }
}
