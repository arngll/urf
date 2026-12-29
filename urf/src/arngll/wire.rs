// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use bytes::Bytes;
use packet_api::v1;

use crate::arngll::link::Mode;
use crate::arngll::{Address, Group, HamAddr, Protocol};
use crate::packet::calls::Endpoint;
use crate::packet::link::{Port, Reception};
use crate::packet::wire::{Malformed, each, moment, optional, port_name, required, wires};
use crate::{port, time};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Arngll;

impl TryFrom<v1::arngll::Address> for Address {
    type Error = Malformed;

    fn try_from(address: v1::arngll::Address) -> Result<Self, Malformed> {
        Self::parse(&address.address).map_err(|why| Malformed::new("address", why))
    }
}

impl From<Address> for v1::arngll::Address {
    fn from(address: Address) -> Self {
        Self { address: address.to_string() }
    }
}

fn octets<const N: usize>(field: &str, octets: &Bytes) -> Result<[u8; N], Malformed> {
    let refused = || Malformed::new(field, format!("{} octets and not {N}", octets.len()));
    octets.as_ref().try_into().map_err(|_| refused())
}

impl TryFrom<v1::arngll::Group> for Group {
    type Error = Malformed;

    fn try_from(group: v1::arngll::Group) -> Result<Self, Malformed> {
        use v1::arngll::group::Family;
        match group.family.ok_or_else(|| Malformed::absent("family"))? {
            Family::Ipv4(end) => octets("ipv4", &end).map(Self::Ipv4),
            Family::Ipv6(end) => octets("ipv6", &end).map(Self::Ipv6),
        }
    }
}

impl From<Group> for v1::arngll::Group {
    fn from(group: Group) -> Self {
        use v1::arngll::group::Family;
        Self {
            family: Some(match group {
                Group::Ipv4(end) => Family::Ipv4(Bytes::copy_from_slice(&end)),
                Group::Ipv6(end) => Family::Ipv6(Bytes::copy_from_slice(&end)),
            }),
        }
    }
}

impl TryFrom<v1::arngll::Endpoint> for Endpoint<Arngll> {
    type Error = Malformed;

    fn try_from(endpoint: v1::arngll::Endpoint) -> Result<Self, Malformed> {
        if endpoint.descriptor.is_empty() {
            return Err(Malformed::absent("descriptor"));
        }
        Ok(Self::new(endpoint.descriptor))
    }
}

impl From<Endpoint<Arngll>> for v1::arngll::Endpoint {
    fn from(endpoint: Endpoint<Arngll>) -> Self {
        Self { descriptor: endpoint.into_bytes() }
    }
}

pub(crate) fn protocol(field: &str, n: u32) -> Result<Protocol, Malformed> {
    Protocol::new(n)
        .ok_or_else(|| Malformed::new(field, format!("{n} is not 1 to {}", Protocol::MOST)))
}

fn with_protocol<T>(
    first: Result<T, Malformed>,
    protocol: Option<u32>,
) -> Result<(T, Option<Protocol>), Malformed> {
    let first = first?;
    Ok((first, protocol.map(|n| self::protocol("protocol", n)).transpose()?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Protocols(BTreeSet<Protocol>);

impl Protocols {
    pub fn new(protocols: impl IntoIterator<Item = Protocol>) -> Option<Self> {
        let protocols: BTreeSet<_> = protocols.into_iter().collect();
        (!protocols.is_empty()).then_some(Self(protocols))
    }

    pub fn iter(&self) -> impl Iterator<Item = Protocol> + '_ {
        self.0.iter().copied()
    }

    fn numbers(self) -> Vec<u32> {
        self.iter().map(Protocol::get).collect()
    }

    fn with_groups(
        groups: Vec<v1::arngll::Group>,
        wire: &[u32],
    ) -> Result<(Vec<Group>, Option<Self>), Malformed> {
        Ok((each(groups, "groups")?, Self::parse(wire)?))
    }

    fn parse(wire: &[u32]) -> Result<Option<Self>, Malformed> {
        let mut protocols = BTreeSet::new();
        for (at, &n) in wire.iter().enumerate() {
            let place = format!("protocols[{at}]");
            if !protocols.insert(protocol(&place, n)?) {
                return Err(Malformed::new(&place, format!("{n} is listed twice")));
            }
        }
        Ok(Self::new(protocols))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub address: Address,
    pub port: port::Name,
    pub groups: Vec<Group>,
    pub protocols: Option<Protocols>,
}

impl TryFrom<v1::arngll::Name> for Name {
    type Error = Malformed;

    fn try_from(name: v1::arngll::Name) -> Result<Self, Malformed> {
        let (groups, protocols) = Protocols::with_groups(name.groups, &name.protocols)?;
        Ok(Self {
            address: required(name.address, "address")?,
            port: port_name("port", &name.port)?,
            groups,
            protocols,
        })
    }
}

impl From<Name> for v1::arngll::Name {
    fn from(name: Name) -> Self {
        let protocols = name.protocols.map_or_else(Vec::new, Protocols::numbers);
        Self {
            address: Some(name.address.into()),
            port: name.port.into(),
            groups: wires(name.groups),
            protocols,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bind {
    pub name: Name,
}

impl TryFrom<v1::arngll::Bind> for Bind {
    type Error = Malformed;

    fn try_from(bind: v1::arngll::Bind) -> Result<Self, Malformed> {
        Ok(Self { name: required(bind.name, "name")? })
    }
}

impl From<Bind> for v1::arngll::Bind {
    fn from(bind: Bind) -> Self {
        Self { name: Some(bind.name.into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bound {
    pub endpoint: Endpoint<Arngll>,
    pub number: u64,
}

impl TryFrom<v1::arngll::Bound> for Bound {
    type Error = Malformed;

    fn try_from(bound: v1::arngll::Bound) -> Result<Self, Malformed> {
        Ok(Self { endpoint: required(bound.endpoint, "endpoint")?, number: bound.number })
    }
}

impl From<Bound> for v1::arngll::Bound {
    fn from(bound: Bound) -> Self {
        Self { endpoint: Some(bound.endpoint.into()), number: bound.number }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointStatus {
    pub number: u64,
    pub endpoint: Option<Endpoint<Arngll>>,
    pub name: Name,
}

impl TryFrom<v1::arngll::EndpointStatus> for EndpointStatus {
    type Error = Malformed;

    fn try_from(status: v1::arngll::EndpointStatus) -> Result<Self, Malformed> {
        Ok(Self {
            number: status.number,
            endpoint: optional(status.endpoint, "endpoint")?,
            name: required(status.name, "name")?,
        })
    }
}

impl From<EndpointStatus> for v1::arngll::EndpointStatus {
    fn from(status: EndpointStatus) -> Self {
        Self {
            number: status.number,
            endpoint: status.endpoint.map(Into::into),
            name: Some(status.name.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Station(Address),
    AllStations,
    Group(Group),
}

impl Destination {
    pub fn of(address: HamAddr) -> Option<Self> {
        if address == HamAddr::BROADCAST {
            Some(Self::AllStations)
        } else {
            let group = || Group::of(address).map(Self::Group);
            Address::of(address).map(Self::Station).or_else(group)
        }
    }

    pub fn ham_addr(self) -> HamAddr {
        match self {
            Self::Station(address) => address.ham_addr(),
            Self::AllStations => HamAddr::BROADCAST,
            Self::Group(group) => group.into(),
        }
    }
}

impl TryFrom<v1::arngll::Destination> for Destination {
    type Error = Malformed;

    fn try_from(destination: v1::arngll::Destination) -> Result<Self, Malformed> {
        use v1::arngll::destination::To;
        match destination.to.ok_or_else(|| Malformed::absent("to"))? {
            To::Station(address) => Ok(Self::Station(required(Some(address), "station")?)),
            To::AllStations(v1::arngll::AllStations {}) => Ok(Self::AllStations),
            To::Group(group) => Ok(Self::Group(required(Some(group), "group")?)),
        }
    }
}

impl From<Destination> for v1::arngll::Destination {
    fn from(destination: Destination) -> Self {
        use v1::arngll::destination::To;
        Self {
            to: Some(match destination {
                Destination::Station(address) => To::Station(address.into()),
                Destination::AllStations => To::AllStations(v1::arngll::AllStations {}),
                Destination::Group(group) => To::Group(group.into()),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sent {
    pub acknowledged: bool,
    pub tries: u32,
}

impl From<v1::arngll::Sent> for Sent {
    fn from(v1::arngll::Sent { acknowledged, tries }: v1::arngll::Sent) -> Self {
        Self { acknowledged, tries }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Send {
    pub port: port::Name,
    pub source: Address,
    pub destination: Destination,
    pub relay: Option<Address>,
    pub acknowledge: Option<bool>,
    pub payload: Bytes,
    pub mode: Option<Mode>,
    pub protocol: Option<Protocol>,
}

impl TryFrom<v1::arngll::Send> for Send {
    type Error = Malformed;

    fn try_from(send: v1::arngll::Send) -> Result<Self, Malformed> {
        let (relay, protocol) = with_protocol(optional(send.relay, "relay"), send.protocol)?;
        Ok(Self {
            port: port_name("port", &send.port)?,
            source: required(send.source, "source")?,
            destination: required(send.destination, "destination")?,
            relay,
            acknowledge: send.acknowledge,
            payload: send.payload,
            mode: optional(send.mode, "mode")?,
            protocol,
        })
    }
}

impl From<Send> for v1::arngll::Send {
    fn from(send: Send) -> Self {
        Self {
            port: send.port.into(),
            source: Some(send.source.into()),
            destination: Some(send.destination.into()),
            relay: send.relay.map(Into::into),
            acknowledge: send.acknowledge,
            payload: send.payload,
            mode: send.mode.map(Into::into),
            protocol: send.protocol.map(Protocol::get),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum Direction {
    #[strum(serialize = "toward relay")]
    TowardRelay,
    #[strum(serialize = "from relay")]
    FromRelay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relayed {
    pub relay: Address,
    pub direction: Option<Direction>,
}

impl TryFrom<v1::arngll::Relayed> for Relayed {
    type Error = Malformed;

    fn try_from(relayed: v1::arngll::Relayed) -> Result<Self, Malformed> {
        let direction = match relayed.direction() {
            v1::arngll::Direction::TowardRelay => Some(Direction::TowardRelay),
            v1::arngll::Direction::FromRelay => Some(Direction::FromRelay),
            v1::arngll::Direction::Unspecified => None,
        };
        Ok(Self { relay: required(relayed.relay, "relay")?, direction })
    }
}

impl From<Relayed> for v1::arngll::Relayed {
    fn from(relayed: Relayed) -> Self {
        let direction = match relayed.direction {
            Some(Direction::TowardRelay) => v1::arngll::Direction::TowardRelay,
            Some(Direction::FromRelay) => v1::arngll::Direction::FromRelay,
            None => v1::arngll::Direction::Unspecified,
        };
        Self { relay: Some(relayed.relay.into()), direction: direction.into() }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Received {
    pub port: port::Name,
    pub at: jiff::Timestamp,
    pub source: Address,
    pub destination: Destination,
    pub relayed: Option<Relayed>,
    pub payload: Bytes,
    pub reception: Option<Reception>,
    pub protocol: Option<Protocol>,
}

impl TryFrom<v1::arngll::Received> for Received {
    type Error = Malformed;

    fn try_from(received: v1::arngll::Received) -> Result<Self, Malformed> {
        let relayed = optional(received.relayed, "relayed");
        let (relayed, protocol) = with_protocol(relayed, received.protocol)?;
        Ok(Self {
            port: port_name("port", &received.port)?,
            at: moment("at", received.at)?,
            source: required(received.source, "source")?,
            destination: required(received.destination, "destination")?,
            relayed,
            payload: received.payload,
            reception: received.reception.map(Into::into),
            protocol,
        })
    }
}

impl From<Received> for v1::arngll::Received {
    fn from(received: Received) -> Self {
        Self {
            port: received.port.into(),
            at: Some(time::wire_timestamp(received.at)),
            source: Some(received.source.into()),
            destination: Some(received.destination.into()),
            relayed: received.relayed.map(Into::into),
            payload: received.payload,
            reception: received.reception.map(Into::into),
            protocol: received.protocol.map(Protocol::get),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ListenEvent {
    Dropped(u64),
    PortChanged(Port),
    Received(Received),
}

impl TryFrom<v1::arngll::ListenEvent> for ListenEvent {
    type Error = Malformed;

    fn try_from(event: v1::arngll::ListenEvent) -> Result<Self, Malformed> {
        use v1::arngll::listen_event::Event as E;
        Ok(match event.event.ok_or_else(|| Malformed::absent("event"))? {
            E::Dropped(dropped) => Self::Dropped(dropped.count),
            E::PortChanged(port) => Self::PortChanged(required(Some(port), "port_changed")?),
            E::Received(packet) => Self::Received(required(Some(packet), "received")?),
        })
    }
}

impl From<ListenEvent> for v1::arngll::ListenEvent {
    fn from(event: ListenEvent) -> Self {
        use v1::arngll::listen_event::Event as E;
        let event = match event {
            ListenEvent::Dropped(count) => E::Dropped(v1::Dropped { count }),
            ListenEvent::PortChanged(port) => E::PortChanged(port.into()),
            ListenEvent::Received(packet) => E::Received(packet.into()),
        };
        Self { event: Some(event) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub source: Address,
    pub destination: Destination,
    pub relayed: Option<Relayed>,
    pub acknowledgment_requested: bool,
    pub payload: Bytes,
}

impl TryFrom<v1::arngll::Frame> for Frame {
    type Error = Malformed;

    fn try_from(frame: v1::arngll::Frame) -> Result<Self, Malformed> {
        Ok(Self {
            source: required(frame.source, "source")?,
            destination: required(frame.destination, "destination")?,
            relayed: optional(frame.relayed, "relayed")?,
            acknowledgment_requested: frame.acknowledgment_requested,
            payload: frame.payload,
        })
    }
}

impl From<Frame> for v1::arngll::Frame {
    fn from(frame: Frame) -> Self {
        Self {
            source: Some(frame.source.into()),
            destination: Some(frame.destination.into()),
            relayed: frame.relayed.map(Into::into),
            acknowledgment_requested: frame.acknowledgment_requested,
            payload: frame.payload,
        }
    }
}
