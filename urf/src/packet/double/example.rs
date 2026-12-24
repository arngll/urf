// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use bytes::Bytes;

use crate::types::port;
use crate::types::rose::Address;
use crate::types::station::testing::id;
use crate::wire::ax25::NeighborLinked;
use crate::wire::calls::{HandedCall, Protocol, Ring, Ringing};
use crate::wire::link::{Link, Medium};
use crate::wire::rose::Station;
use crate::wire::station::Identity;
use crate::wire::{Via, ax25, netrom, rose};

const RINGING: Bytes = Bytes::from_static(b"ringing");

fn vhf() -> Link {
    let port = port::Name::parse("vhf").unwrap();
    Link { port, medium: Medium::Wire, bit_rate: 1200, largest_frame: 256 }
}

pub fn ax25_caller() -> ax25::Caller {
    ax25::Caller {
        remote: id("W1AW-5"),
        local: id("KZ2X-7"),
        via: Via::DIRECT,
        link: vhf(),
        version: Some(ax25::Version::V2_0),
        rides_link: true,
        pid: ax25::ClientPid::IP,
        behind: Via::DIRECT,
    }
}

pub fn ax25_established() -> ax25::Established {
    ax25::Established {
        remote: id("W1AW-5"),
        local: id("KZ2X-7"),
        via: Via::DIRECT,
        effective: ax25::Effective { pid: 0xCC, ..ax25::testing::effective(ax25::Version::V2_0) },
        largest_packet: 300,
        link: vhf(),
    }
}

fn through_n0call() -> NeighborLinked {
    NeighborLinked { neighbor: id("N0CALL"), link: vhf() }
}

pub fn netrom_caller() -> netrom::Caller {
    netrom::Caller {
        remote: netrom::Address { node: id("N0CALL"), user: id("G4KLX") },
        local: id("KZ2X-3"),
        window: 4,
        through: through_n0call(),
    }
}

pub fn netrom_established() -> netrom::Established {
    netrom::Established {
        remote: netrom::Address { node: id("N0CALL"), user: id("G4KLX") },
        local: netrom::Address { node: id("KZ2X"), user: id("KZ2X-3") },
        window: 4,
        largest_packet: 32_639,
        through: through_n0call(),
    }
}

fn through_w1aw() -> NeighborLinked {
    NeighborLinked { neighbor: id("W1AW"), link: vhf() }
}

fn ip_at(digits: &str) -> rose::Party {
    Station { address: Address::parse_str(digits).unwrap(), ax25: id("IP") }.into()
}

pub fn rose_caller() -> rose::Caller {
    rose::Caller {
        remote: ip_at("2403110200"),
        local: ip_at("2403110100"),
        via: rose::Path::DIRECT,
        called_via: rose::Path::DIRECT,
        through: through_w1aw(),
        lci: 9.try_into().unwrap(),
        random_number: Some(0x01A5),
        user_data: rose::UserData::new(Bytes::from_static(&[0xCC, 1, 2])).unwrap(),
    }
}

pub fn rose_established() -> rose::Established {
    rose::Established {
        remote: ip_at("2403110200"),
        local: ip_at("2403110100"),
        lci: 1,
        largest_packet: 32_639,
        through: through_w1aw(),
    }
}

pub fn node_identity() -> Identity {
    let node = netrom::Node { address: id("KZ2X-3"), alias: None, own_addresses: BTreeSet::new() };
    Identity { netrom: Some(node), ..Identity::default() }
}

fn ring<P: Protocol>(caller: P::Caller) -> Ring<P> {
    Ring { ringing: Ringing::new(RINGING), number: 7, caller }
}

pub fn handed_ax25(caller: ax25::Caller) -> HandedCall {
    HandedCall::Ax25(ring(caller))
}

pub fn handed_netrom(caller: netrom::Caller) -> HandedCall {
    HandedCall::Netrom(ring(caller))
}

pub fn handed_rose(caller: rose::Caller) -> HandedCall {
    HandedCall::Rose(ring(caller))
}
