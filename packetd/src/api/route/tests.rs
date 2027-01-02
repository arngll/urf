// SPDX-License-Identifier: ISC

use urf::packet::link::{self, Framing, Modulation, Offers};
use urf::packet::wire::{Settings, Via};
use urf::station::testing::id;
use urf::station::wire::NeighborOptions;
use urf::station::{Ssid, SsidRange};

use super::*;
use crate::flexnet::Reached;

const VHF: port::Num = port::num(1);
const UHF: port::Num = port::num(2);
const HF: port::Num = port::num(3);

const AFSK: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
const IL2P: Mode = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
const G3RUH: Mode = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Hdlc };

fn name(text: &str) -> port::Name {
    text.parse().unwrap()
}

fn path(hops: &[&str]) -> Path {
    Via::new(hops.iter().map(|hop| id(hop)).collect()).unwrap()
}

fn port(num: port::Num, named: &str, callsign: &str, mode: Mode) -> Port {
    let offers = Offers::Radio { default: Some(mode), modes: vec![mode, IL2P] };
    let described = link::Port {
        name: name(named),
        offers,
        bit_rate: 1200,
        largest_frame: 256,
        largest_arngll_packet: std::num::NonZeroU16::new(256).unwrap(),
        paclen: std::num::NonZeroU16::new(256).unwrap(),
        arngll_protocol: None,
        loss: None,
        occupancy: None,
        effective_packet_size: None,
    };
    Port { num, address: Some(id(callsign)), described }
}

fn ports() -> Vec<Port> {
    vec![
        port(VHF, "vhf", "KZ2X-1", AFSK),
        port(UHF, "uhf", "KZ2X-2", G3RUH),
        port(HF, "hf", "KZ2X-1", AFSK),
    ]
}

fn neighbor(call: &str, port: port::Num, via: &[&str]) -> Neighbor {
    Neighbor {
        at: at(call, port),
        via: path(via),
        mode: None,
        netrom: None,
        max_calls: None,
        options: NeighborOptions::default(),
    }
}

fn neighbors() -> Vec<Neighbor> {
    vec![
        neighbor("N7LEM", HF, &[]),
        neighbor("N7LEM", UHF, &["WIDE"]),
        neighbor("RELAY", UHF, &[]),
        neighbor("DIGI", VHF, &[]),
        neighbor("DIGI", UHF, &[]),
    ]
}

fn dial(destination: &str) -> Dial {
    Dial {
        destination: id(destination),
        ssid: None,
        via: Via::DIRECT,
        port: None,
        mode: None,
        options: Settings::default(),
        behalf: None,
    }
}

fn routed(source: &str, dial: &Dial) -> Result<Route, NotRouted> {
    Route::of(id(source), dial, false, &ports(), &neighbors(), None)
}

fn on(port: port::Num, via: &[&str]) -> Route {
    Route::Port { port, repeated: None, via: path(via) }
}

fn from_the_node_on(port: port::Num, via: &[&str]) -> Route {
    Route::Port { port, repeated: Some(id("KZ2X-1")), via: path(via) }
}

fn by_flexnet(reached: Reached) -> ByFlexnet {
    let ssids = SsidRange::new(Ssid::S1, Ssid::S9).unwrap();
    ByFlexnet { node: Addresses { callsign: id("KZ2X").callsign(), ssids }, reached }
}

fn at(call: &str, port: port::Num) -> protocol::netrom::routing::Via<port::Num> {
    protocol::netrom::routing::Via { id: id(call), port }
}

fn with_flexnet(source: &str, dial: &Dial, reached: Reached) -> Result<Route, NotRouted> {
    Route::of(id(source), dial, false, &ports(), &neighbors(), Some(by_flexnet(reached)))
}

#[test]
fn the_port_and_path_a_request_gives_are_what_it_gets() {
    let named = Dial { port: Some(name("uhf")), ..dial("N7LEM") };
    assert_eq!(routed("KZ2X-1", &named), Ok(on(UHF, &[])));
    let through = Dial { via: path(&["DIGI"]), ..named };
    assert_eq!(routed("KZ2X-1", &through), Ok(on(UHF, &["DIGI"])));
    let unknown = Dial { port: Some(name("shf")), ..through };
    assert_eq!(routed("KZ2X-1", &unknown), Err(NotRouted::NoSuchPort));
}

#[test]
fn a_call_to_a_name_answered_here_goes_over_the_loopback_unless_it_gives_a_route() {
    let here = |dial: &Dial| Route::of(id("KZ2X-1"), dial, true, &ports(), &neighbors(), None);
    let local = dial("KZ2X-7");
    assert_eq!(here(&local), Ok(Route::Loopback));
    let out = Dial { port: Some(name("vhf")), ..local.clone() };
    assert_eq!(here(&out), Ok(on(VHF, &[])));
    let out_and_back = Dial { via: path(&["RELAY"]), ..local.clone() };
    assert_eq!(here(&out_and_back), Ok(on(UHF, &["RELAY"])));
    let asked = Dial { port: Some(port::Name::local()), ..local };
    assert_eq!(routed("KZ2X-1", &asked), Ok(Route::Loopback));
    let through = Dial { via: path(&["RELAY"]), ..asked };
    assert_eq!(routed("KZ2X-1", &through), Err(NotRouted::NoRoute));
}

#[test]
fn digipeaters_alone_go_by_the_port_the_first_of_them_is_a_neighbor_on() {
    let through = |via: &[&str]| Dial { via: path(via), ..dial("W1AW") };
    assert_eq!(routed("KZ2X-1", &through(&["RELAY", "DIGI"])), Ok(on(UHF, &["RELAY", "DIGI"])));
    assert_eq!(routed("KZ2X-1", &through(&["DIGI"])), Err(NotRouted::SeveralPorts));
    assert_eq!(
        routed("KZ2X-1", &through(&["WIDE"])),
        Ok(on(VHF, &["WIDE"])),
        "no neighbor: the source's port"
    );
}

#[test]
fn a_configured_neighbor_is_called_on_its_lowest_port_by_its_path() {
    assert_eq!(routed("KZ2X-1", &dial("N7LEM")), Ok(on(UHF, &["WIDE"])));
}

#[test]
fn a_call_to_anyone_else_goes_by_the_lowest_port_its_source_is_the_callsign_of() {
    assert_eq!(routed("KZ2X-1", &dial("W1AW")), Ok(on(VHF, &[])));
    assert_eq!(routed("KZ2X-2", &dial("W1AW")), Ok(on(UHF, &[])));
    assert_eq!(routed("KZ2X-9", &dial("W1AW")), Err(NotRouted::NoRoute));
}

#[test]
fn a_destination_flexnet_reaches_through_a_neighbor_goes_by_it_on_its_port() {
    let through = Reached::Through(at("DB0FHN", UHF));
    assert_eq!(with_flexnet("KZ2X-9", &dial("W1AW"), through), Ok(on(UHF, &["DB0FHN"])));
    assert_eq!(with_flexnet("KZ2X-1", &dial("W1AW"), through), Ok(on(UHF, &["DB0FHN"])));
}

#[test]
fn a_flexnet_neighbor_and_an_address_in_its_range_are_called_without_a_digipeater() {
    let directly = Reached::Directly(at("DB0FHN", UHF));
    assert_eq!(with_flexnet("KZ2X-1", &dial("DB0FHN"), directly), Ok(on(UHF, &[])));
    assert_eq!(with_flexnet("KZ2X-1", &dial("DB0FHN-12"), directly), Ok(on(UHF, &[])));
}

#[test]
fn a_flexnet_neighbor_configured_with_a_path_is_reached_by_it() {
    let n7lem = at("N7LEM", UHF);
    let through = with_flexnet("KZ2X-1", &dial("W1AW"), Reached::Through(n7lem));
    assert_eq!(through, Ok(on(UHF, &["WIDE", "N7LEM"])));
    let directly = with_flexnet("KZ2X-1", &dial("N7LEM-3"), Reached::Directly(n7lem));
    assert_eq!(directly, Ok(on(UHF, &["WIDE"])));
}

#[test]
fn a_route_given_the_loopback_and_a_configured_neighbor_go_before_flexnet() {
    let through = Reached::Through(at("DB0FHN", UHF));
    let named = Dial { port: Some(name("uhf")), ..dial("W1AW") };
    assert_eq!(with_flexnet("KZ2X-1", &named, through), Ok(on(UHF, &[])));
    let digipeated = Dial { via: path(&["WIDE"]), ..dial("W1AW") };
    assert_eq!(with_flexnet("KZ2X-1", &digipeated, through), Ok(on(VHF, &["WIDE"])));
    assert_eq!(with_flexnet("KZ2X-1", &dial("RELAY"), through), Ok(on(UHF, &[])));
    let through = Some(by_flexnet(through));
    let here = Route::of(id("KZ2X-1"), &dial("W1AW"), true, &ports(), &neighbors(), through);
    assert_eq!(here, Ok(Route::Loopback));
}

#[test]
fn a_call_from_outside_the_nodes_range_that_flexnet_routes_has_passed_the_node() {
    let through = Reached::Through(at("DB0FHN", UHF));
    let expected = Ok(from_the_node_on(UHF, &["DB0FHN"]));
    assert_eq!(with_flexnet("N0AAA", &dial("W1AW"), through), expected);
    assert_eq!(with_flexnet("KZ2X-10", &dial("W1AW"), through), expected);
    assert_eq!(with_flexnet("KZ2X", &dial("W1AW"), through), expected);
    let directly = Reached::Directly(at("DB0FHN", UHF));
    let expected = Ok(from_the_node_on(UHF, &[]));
    assert_eq!(with_flexnet("N0AAA", &dial("DB0FHN-12"), directly), expected);
}

#[test]
fn a_call_from_outside_the_nodes_range_by_any_other_way_has_not_passed_the_node() {
    let through = Reached::Through(at("DB0FHN", UHF));
    assert_eq!(with_flexnet("N0AAA", &dial("RELAY"), through), Ok(on(UHF, &[])));
    let named = Dial { port: Some(name("uhf")), ..dial("W1AW") };
    assert_eq!(with_flexnet("N0AAA", &named, through), Ok(on(UHF, &[])));
    let digipeated = Dial { via: path(&["RELAY"]), ..dial("W1AW") };
    assert_eq!(with_flexnet("N0AAA", &digipeated, through), Ok(on(UHF, &["RELAY"])));
}

#[test]
fn the_nodes_address_counts_toward_the_eight_digipeaters_of_a_call() {
    let hops = ["N0AAA", "N0AAB", "N0AAC", "N0AAD", "N0AAE", "N0AAF", "N0AAG"];
    let far = [neighbor("DB0FHN", UHF, &hops)];
    let through = Some(by_flexnet(Reached::Through(at("DB0FHN", UHF))));
    let routed = |source| Route::of(id(source), &dial("W1AW"), false, &ports(), &far, through);
    let eight = [&hops[..], &["DB0FHN"]].concat();
    assert_eq!(routed("KZ2X-9"), Ok(on(UHF, &eight)));
    assert_eq!(routed("N0AAA"), Err(NotRouted::NoRoute));
}

#[test]
fn a_flexnet_neighbor_on_a_port_the_call_may_not_use_gives_no_route() {
    let vhf_alone = &ports()[..1];
    let through = Some(by_flexnet(Reached::Through(at("DB0FHN", UHF))));
    let routed = |source| Route::of(id(source), &dial("W1AW"), false, vhf_alone, &[], through);
    assert_eq!(routed("KZ2X-1"), Ok(on(VHF, &[])));
    assert_eq!(routed("KZ2X-9"), Err(NotRouted::NoRoute));
}

#[test]
fn a_mode_is_one_the_port_offers() {
    let asking = |mode| Dial { mode: Some(mode), ..dial("W1AW") };
    assert_eq!(routed("KZ2X-2", &asking(G3RUH)), Ok(on(UHF, &[])));
    assert_eq!(routed("KZ2X-2", &asking(AFSK)), Err(NotRouted::ModeNotOffered));
    let looped = Route::of(id("KZ2X-2"), &asking(AFSK), true, &ports(), &neighbors(), None);
    assert_eq!(looped, Err(NotRouted::ModeNotOffered));
}
