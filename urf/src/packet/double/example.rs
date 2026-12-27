// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use bytes::Bytes;

use crate::ax25::wire::NeighborLinked;
use crate::packet::calls::{HandedCall, Protocol, Ring, Ringing};
use crate::packet::link::{Link, Medium};
use crate::packet::wire::Via;
use crate::rose::Address;
use crate::rose::wire::Station;
use crate::station::testing::id;
use crate::station::wire::Identity;
use crate::{ax25, netrom, port, rose};

const RINGING: Bytes = Bytes::from_static(b"ringing");

fn vhf() -> Link {
    let port = "vhf".parse::<port::Name>().unwrap();
    Link { port, medium: Medium::Wire, bit_rate: 1200, largest_frame: 256 }
}

pub fn ax25_caller() -> ax25::wire::Caller {
    ax25::wire::Caller {
        remote: id("W1AW-5"),
        local: id("KZ2X-7"),
        via: Via::DIRECT,
        link: vhf(),
        version: Some(ax25::wire::Version::V2_0),
        rides_link: true,
        pid: ax25::wire::ClientPid::IP,
        behind: Via::DIRECT,
    }
}

pub fn ax25_established() -> ax25::wire::Established {
    ax25::wire::Established {
        remote: id("W1AW-5"),
        local: id("KZ2X-7"),
        via: Via::DIRECT,
        effective: ax25::wire::Effective {
            pid: 0xCC,
            ..ax25::wire::testing::effective(ax25::wire::Version::V2_0)
        },
        largest_packet: 300,
        link: vhf(),
    }
}

fn through_n0call() -> NeighborLinked {
    NeighborLinked { neighbor: id("N0CALL"), link: vhf(), local: id("KZ2X") }
}

pub fn netrom_caller() -> netrom::wire::Caller {
    netrom::wire::Caller {
        remote: netrom::wire::Address { node: id("N0CALL"), user: id("G4KLX") },
        local: id("KZ2X-3"),
        window: 4,
        through: through_n0call(),
    }
}

pub fn netrom_established() -> netrom::wire::Established {
    netrom::wire::Established {
        remote: netrom::wire::Address { node: id("N0CALL"), user: id("G4KLX") },
        local: netrom::wire::Address { node: id("KZ2X"), user: id("KZ2X-3") },
        window: 4,
        largest_packet: 32_639,
        through: through_n0call(),
    }
}

fn through_w1aw() -> NeighborLinked {
    NeighborLinked { neighbor: id("W1AW"), link: vhf(), local: id("KZ2X") }
}

fn ip_at(digits: &str) -> rose::wire::Party {
    Station { address: digits.parse::<Address>().unwrap(), ax25: id("IP") }.into()
}

pub fn rose_caller() -> rose::wire::Caller {
    rose::wire::Caller {
        remote: ip_at("2403110200"),
        local: ip_at("2403110100"),
        via: rose::wire::Path::DIRECT,
        called_via: rose::wire::Path::DIRECT,
        through: through_w1aw(),
        lci: 9.try_into().unwrap(),
        random_number: Some(0x01A5),
        user_data: rose::wire::UserData::new(Bytes::from_static(&[0xCC, 1, 2])).unwrap(),
    }
}

pub fn rose_established() -> rose::wire::Established {
    rose::wire::Established {
        remote: ip_at("2403110200"),
        local: ip_at("2403110100"),
        lci: 1,
        largest_packet: 32_639,
        through: through_w1aw(),
    }
}

pub fn node_identity() -> Identity {
    let node = netrom::wire::Node { id: id("KZ2X-3"), alias: None, addresses: BTreeSet::new() };
    Identity { netrom: Some(node), ..Identity::default() }
}

fn ring<P: Protocol>(caller: P::Caller) -> Ring<P> {
    Ring { ringing: Ringing::new(RINGING), number: 7, caller }
}

pub fn handed_ax25(caller: ax25::wire::Caller) -> HandedCall {
    HandedCall::Ax25(ring(caller))
}

pub fn handed_netrom(caller: netrom::wire::Caller) -> HandedCall {
    HandedCall::Netrom(ring(caller))
}

pub fn handed_rose(caller: rose::wire::Caller) -> HandedCall {
    HandedCall::Rose(ring(caller))
}
