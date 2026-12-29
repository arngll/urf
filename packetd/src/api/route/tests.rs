// SPDX-License-Identifier: ISC

use urf::packet::link::{self, Framing, Modulation, Offers};
use urf::packet::wire::{Settings, Via};
use urf::station::testing::id;
use urf::station::wire::NeighborOptions;

use super::*;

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
        paclen: std::num::NonZeroU16::new(256).unwrap(),
        arngll_protocol: None,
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

fn neighbor(at: &str, port: port::Num, via: &[&str]) -> Neighbor {
    let at = protocol::netrom::routing::Via { id: id(at), port };
    Neighbor {
        at,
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
    Route::of(id(source), dial, false, &ports(), &neighbors())
}

fn on(port: port::Num, via: &[&str]) -> Route {
    Route::Port { port, via: path(via) }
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
    let here = |dial: &Dial| Route::of(id("KZ2X-1"), dial, true, &ports(), &neighbors());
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
fn a_mode_is_one_the_port_offers() {
    let asking = |mode| Dial { mode: Some(mode), ..dial("W1AW") };
    assert_eq!(routed("KZ2X-2", &asking(G3RUH)), Ok(on(UHF, &[])));
    assert_eq!(routed("KZ2X-2", &asking(AFSK)), Err(NotRouted::ModeNotOffered));
    let looped = Route::of(id("KZ2X-2"), &asking(AFSK), true, &ports(), &neighbors());
    assert_eq!(looped, Err(NotRouted::ModeNotOffered));
}
