// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

use bytes::Bytes;

use urf::codec::nd::{self, LinkLayer};
use urf::station;
use urf::types::arngll::{self, Eui48, HamAddr};
use urf::types::{arp, rose};

const ASSIGNED: u8 = 0x06;
const GROUP_BIT: u8 = 0x01;
const HEADER: usize = 14;
const IPV4: u16 = 0x0800;
const ARP: u16 = 0x0806;
const IPV6: u16 = 0x86DD;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Ipv4,
    Arp,
    Ipv6,
}

impl Kind {
    fn of(number: u16) -> Option<Self> {
        match number {
            IPV4 => Some(Self::Ipv4),
            ARP => Some(Self::Arp),
            IPV6 => Some(Self::Ipv6),
            _ => None,
        }
    }

    fn number(self) -> u16 {
        match self {
            Self::Ipv4 => IPV4,
            Self::Arp => ARP,
            Self::Ipv6 => IPV6,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Frame<'a> {
    pub(crate) destination: Address,
    pub(crate) source: Address,
    pub(crate) kind: Kind,
    pub(crate) payload: &'a [u8],
}

impl<'a> Frame<'a> {
    pub(crate) fn read(bytes: &'a [u8]) -> Option<Self> {
        let (header, payload) = bytes.split_first_chunk::<HEADER>()?;
        let [d0, d1, d2, d3, d4, d5, s0, s1, s2, s3, s4, s5, k0, k1] = *header;
        let kind = Kind::of(u16::from_be_bytes([k0, k1]))?;
        let (destination, source) =
            (Address([d0, d1, d2, d3, d4, d5]), Address([s0, s1, s2, s3, s4, s5]));
        Some(Self { destination, source, kind, payload })
    }

    pub(crate) fn write(
        destination: Address,
        source: Address,
        kind: Kind,
        payload: &[u8],
    ) -> Vec<u8> {
        [&destination.0[..], &source.0, &kind.number().to_be_bytes(), payload].concat()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bound<S> {
    Station(S),
    Everyone,
    Nobody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Address(pub(crate) [u8; 6]);

impl Address {
    pub(crate) const BROADCAST: Self = Self([0xFF; 6]);

    pub(crate) fn is_group(self) -> bool {
        self.0[0] & GROUP_BIT != 0
    }
}

pub(crate) trait Station: Copy + Ord {
    fn form(self) -> Option<Eui48>;
    fn from_form(form: Eui48) -> Option<Self>;
}

impl Station for station::Id {
    fn form(self) -> Option<Eui48> {
        HamAddr::try_from_callsign(&self.to_string()).ok()?.eui48()
    }

    fn from_form(form: Eui48) -> Option<Self> {
        let id = Self::parse(&form.ham_addr()?.to_callsign()).ok()?;
        (id.form() == Some(form)).then_some(id)
    }
}

impl Station for arngll::Address {
    fn form(self) -> Option<Eui48> {
        self.ham_addr().eui48()
    }

    fn from_form(form: Eui48) -> Option<Self> {
        form.ham_addr().and_then(Self::of)
    }
}

impl Station for rose::Address {
    fn form(self) -> Option<Eui48> {
        None
    }

    fn from_form(_form: Eui48) -> Option<Self> {
        None
    }
}

#[derive(Debug)]
pub(crate) struct Addresses<S> {
    given: BTreeMap<S, Address>,
    named: BTreeMap<Address, S>,
    next: u32,
}

impl<S> Default for Addresses<S> {
    fn default() -> Self {
        Self { given: BTreeMap::new(), named: BTreeMap::new(), next: 0 }
    }
}

impl<S: Station> Addresses<S> {
    pub(crate) fn of(&mut self, station: S) -> Address {
        if let Some(form) = station.form() {
            return Address(form.octets());
        }
        if let Some(&given) = self.given.get(&station) {
            return given;
        }
        self.next += 1;
        let [_, high, middle, low] = self.next.to_be_bytes();
        let address = Address([ASSIGNED, 0, 0, high, middle, low]);
        self.given.insert(station, address);
        self.named.insert(address, station);
        address
    }

    pub(crate) fn bound(&self, destination: Address) -> Bound<S> {
        if destination.is_group() {
            return Bound::Everyone;
        }
        self.station(destination).map_or(Bound::Nobody, Bound::Station)
    }

    pub(crate) fn station(&self, address: Address) -> Option<S> {
        if let Some(&station) = self.named.get(&address) {
            return Some(station);
        }
        S::from_form(Eui48::from(address.0))
    }
}

pub(crate) struct Tap<S> {
    pub(crate) stations: Addresses<S>,
    pub(crate) own: Address,
    fixed: BTreeMap<Ipv4Addr, S>,
}

impl<S: Station> Tap<S> {
    pub(crate) fn new(own: S, fixed: BTreeMap<Ipv4Addr, S>) -> Self {
        let mut stations = Addresses::default();
        let own = stations.of(own);
        Self { stations, own, fixed }
    }

    pub(crate) fn answer(&mut self, asked: &arp::Packet<[u8; 6]>) -> Option<Vec<u8>> {
        let fixed =
            (asked.operation == arp::Operation::Request).then(|| self.fixed.get(&asked.target));
        let mac = self.stations.of(*fixed.flatten()?);
        let told = arp::Packet {
            operation: arp::Operation::Reply,
            sender_hardware: mac.0,
            sender: asked.target,
            target_hardware: Some(asked.sender_hardware),
            target: asked.sender,
        };
        let written = urf::codec::arp::encode_ethernet(&told);
        Some(Frame::write(Address(asked.sender_hardware), mac, Kind::Arp, &written))
    }

    pub(crate) fn framed_from(&mut self, from: S, kind: Kind, payload: &[u8]) -> Vec<u8> {
        Frame::write(self.own, self.stations.of(from), kind, payload)
    }
}

pub(crate) fn ipv4_of(payload: &[u8]) -> Option<(Ipv4Addr, Bytes)> {
    let header = urf::codec::ip::parse(payload).ok()?;
    let length = usize::from(header.length).min(payload.len());
    Some((header.dst, Bytes::copy_from_slice(&payload[..length])))
}

pub(crate) fn group_of(destination: IpAddr) -> Address {
    match destination {
        IpAddr::V4(group) if group.is_multicast() => {
            let [_, b, c, d] = group.octets();
            Address([0x01, 0x00, 0x5E, b & 0x7F, c, d])
        }
        IpAddr::V4(_) => Address::BROADCAST,
        IpAddr::V6(group) => {
            let [.., a, b, c, d] = group.octets();
            Address([0x33, 0x33, a, b, c, d])
        }
    }
}

pub(crate) fn to_link<S: Station>(
    stations: &Addresses<S>,
    packet: &arp::Packet<[u8; 6]>,
) -> Option<arp::Packet<S>> {
    let sender_hardware = stations.station(Address(packet.sender_hardware))?;
    let target_hardware =
        packet.target_hardware.and_then(|target| stations.station(Address(target)));
    let arp::Packet { operation, sender, target, .. } = *packet;
    Some(arp::Packet { operation, sender_hardware, sender, target_hardware, target })
}

pub(crate) fn to_ethernet<S: Station>(
    stations: &mut Addresses<S>,
    packet: &arp::Packet<S>,
) -> arp::Packet<[u8; 6]> {
    let sender_hardware = stations.of(packet.sender_hardware).0;
    let target_hardware = packet.target_hardware.map(|target| stations.of(target).0);
    let arp::Packet { operation, sender, target, .. } = *packet;
    arp::Packet { operation, sender_hardware, sender, target_hardware, target }
}

pub(crate) fn relinked_to_link(
    stations: &Addresses<arngll::Address>,
    packet: &[u8],
) -> Result<Vec<u8>, nd::Error> {
    nd::relink(packet, |link| match link {
        LinkLayer::Ethernet(mac) => stations.station(Address(mac)).map(LinkLayer::Station),
        LinkLayer::Station(_) => Some(link),
    })
}

pub(crate) fn relinked_to_ethernet(
    stations: &mut Addresses<arngll::Address>,
    packet: &[u8],
) -> Result<Vec<u8>, nd::Error> {
    nd::relink(packet, |link| match link {
        LinkLayer::Station(station) => Some(LinkLayer::Ethernet(stations.of(station).0)),
        LinkLayer::Ethernet(_) => Some(link),
    })
}

pub(crate) fn own(link: &crate::config::Link) -> Address {
    match link {
        crate::config::Link::Ax25(ax25) => Addresses::default().of(ax25.id),
        crate::config::Link::Netrom(netrom) => Addresses::default().of(netrom.id),
        crate::config::Link::Rose(rose) => Addresses::default().of(rose.address),
        crate::config::Link::Arngll(arngll) => Addresses::default().of(arngll.address),
    }
}

#[cfg(test)]
mod tests;
