// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::time::Duration;

use super::*;
use crate::packet::calls::{DialedStatus, EndpointStatus, Figures, Protocol, RingingStatus};
use crate::packet::double::example::{
    ax25_caller, ax25_established, netrom_established, rose_established,
};
use crate::packet::wire::{Settings, State};
use crate::station::testing::id;
use crate::station::wire::ProtocolObjects;
use crate::station::{self, Pattern};
use crate::{ax25, netrom, rose};

const SINCE: jiff::Timestamp = jiff::Timestamp::constant(1_800_000_000, 0);

fn endpoint<P: Protocol>(name: P::Name) -> EndpointStatus<P> {
    EndpointStatus {
        number: 1,
        endpoint: None,
        name,
        backlog: 5,
        answer_time: Duration::from_secs(60),
        ringing: 0,
    }
}

fn dialed<P: Protocol>(source: P::Source, dial: P::Dial) -> DialedStatus<P> {
    DialedStatus { number: 2, dialed: None, source, dial, since: SINCE }
}

fn established<P: Protocol>(inbound: bool, established: P::Established) -> CircuitStatus<P> {
    CircuitStatus {
        number: 3,
        circuit: None,
        inbound,
        attached: true,
        state: State::Connected,
        since: SINCE,
        established,
        figures: Figures::default(),
        call: None,
        ended: None,
        effective_packet_size: None,
    }
}

fn number() -> rose::Address {
    "2043651001".parse::<rose::Address>().unwrap()
}

fn in_use(objects: &Objects) -> BTreeSet<station::Id> {
    status(objects).in_use()
}

fn ids<const N: usize>(calls: [&str; N]) -> BTreeSet<station::Id> {
    calls.map(id).into()
}

#[test]
fn a_call_being_dialed_has_the_addresses_at_both_its_ends_in_use() {
    let to_w1aw = ax25::wire::Dial {
        destination: id("W1AW"),
        ssid: None,
        via: ax25::wire::Path::DIRECT,
        port: None,
        mode: None,
        options: Settings::default(),
        behalf: None,
    };
    let ax25 = ProtocolObjects {
        dialed: vec![dialed(id("KZ2X-8"), to_w1aw)],
        ..ProtocolObjects::default()
    };
    assert_eq!(in_use(&Objects { ax25, ..Objects::default() }), ids(["KZ2X-8", "W1AW"]));

    let to_vk2dot = netrom::wire::Dial {
        destination: netrom::wire::Called::Node(id("VK2DOT")),
        user: id("KZ2X-8"),
        through: None,
        options: Settings::default(),
    };
    let netrom = ProtocolObjects {
        dialed: vec![dialed(id("N7LEM"), to_vk2dot)],
        ..ProtocolObjects::default()
    };
    assert_eq!(
        in_use(&Objects { netrom, ..Objects::default() }),
        ids(["KZ2X-8", "N7LEM", "VK2DOT"])
    );

    let to_w9dx = rose::wire::Dial {
        destination: number(),
        called: Some(id("W9DX")),
        via: rose::wire::Digipeaters::DIRECT,
        options: Settings::default(),
        user_data: rose::wire::UserData::default(),
    };
    let from = rose::wire::Station { address: number(), ax25: id("KZ2X-8") };
    let rose =
        ProtocolObjects { dialed: vec![dialed(from, to_w9dx)], ..ProtocolObjects::default() };
    assert_eq!(in_use(&Objects { rose, ..Objects::default() }), ids(["KZ2X-8", "W9DX"]));
}

#[test]
fn a_call_that_rings_has_the_addresses_at_both_its_ends_in_use() {
    let rings = RingingStatus { number: 4, ringing: None, caller: ax25_caller(), since: SINCE };
    let ax25 = ProtocolObjects { ringing: vec![rings], ..ProtocolObjects::default() };
    assert_eq!(in_use(&Objects { ax25, ..Objects::default() }), ids(["KZ2X-7", "W1AW-5"]));
}

#[test]
fn an_endpoint_has_the_address_it_names_in_use_and_none_if_it_leaves_the_ssid_open() {
    let any_vk2dot = Pattern { callsign: id("VK2DOT").callsign(), ssid: None };
    let ax25 = ProtocolObjects {
        endpoints: vec![
            endpoint(ax25::wire::Name::new(id("KZ2X-8").into(), vec![])),
            endpoint(ax25::wire::Name::new(any_vk2dot, vec![])),
            endpoint(ax25::wire::Name::digipeater(id("KZ2X-9"), vec![])),
        ],
        ..ProtocolObjects::default()
    };
    let netrom = ProtocolObjects {
        endpoints: vec![
            endpoint(netrom::wire::Name::CallsOnly),
            endpoint(netrom::wire::Name::Station { id: id("KZ2X-3"), advertise: vec![] }),
            endpoint(netrom::wire::Name::AnySsid(id("VK2DOT").callsign())),
        ],
        ..ProtocolObjects::default()
    };
    let at = rose::wire::Station { address: number(), ax25: id("KZ2X-4") };
    let rose = ProtocolObjects {
        endpoints: vec![endpoint(rose::wire::Name::new(at))],
        ..ProtocolObjects::default()
    };
    let objects = Objects { ax25, netrom, rose, ..Objects::default() };
    assert_eq!(in_use(&objects), ids(["KZ2X-3", "KZ2X-4", "KZ2X-8", "KZ2X-9"]));
}

#[test]
fn a_circuit_has_the_addresses_at_both_its_ends_in_use() {
    let ax25 = ProtocolObjects {
        circuits: vec![established(true, ax25_established())],
        ..ProtocolObjects::default()
    };
    assert_eq!(in_use(&Objects { ax25, ..Objects::default() }), ids(["KZ2X-7", "W1AW-5"]));
    let rose = ProtocolObjects {
        circuits: vec![established(false, rose_established())],
        ..ProtocolObjects::default()
    };
    assert_eq!(in_use(&Objects { rose, ..Objects::default() }), ids(["IP"]));
}

#[test]
fn a_netrom_circuits_user_is_whom_it_was_placed_for_at_whichever_end_that_is() {
    let circuits =
        vec![established(true, netrom_established()), established(false, netrom_established())];
    let netrom = ProtocolObjects { circuits, ..ProtocolObjects::default() };
    let status = status(&Objects { netrom, ..Objects::default() });
    let users: Vec<_> = status.circuits.iter().map(|circuit| circuit.user).collect();
    assert_eq!(users, [Some(id("G4KLX")), Some(id("KZ2X-3"))]);
    assert_eq!(status.in_use(), ids(["G4KLX", "KZ2X", "KZ2X-3", "N0CALL"]));
}
