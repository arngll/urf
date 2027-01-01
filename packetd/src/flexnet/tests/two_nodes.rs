// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use protocol::ax25::Version;
use urf::ax25::wire::{Dial, Path, Setting};
use urf::packet::wire::Settings;
use urf_protocol::ax25::{Final, Modulus, Seq};

use super::stations::{Hops, Station, along, read, told};
use super::*;
use crate::api::route::{self, ByFlexnet, Route};
use crate::listener::{Address, Kind, Ports};
use crate::switch::IfLinked;

const TICKS_ON_THE_AIR: u32 = 3;

#[derive(Default)]
struct Air(VecDeque<(u32, Bytes)>);

impl Air {
    fn carry(&mut self, ticks: u32, frames: Vec<Bytes>) {
        self.0.extend(frames.into_iter().map(|frame| (ticks + TICKS_ON_THE_AIR, frame)));
    }

    fn deliver(&mut self, ticks: u32, to: &Station) {
        while let Some((_, frame)) = self.0.pop_front_if(|(due, _)| *due <= ticks) {
            to.switch.route_frame(VHF, &frame);
        }
    }
}

struct Pair {
    start: Instant,
    caller: Station,
    called: Station,
    to_caller: Air,
    to_called: Air,
}

impl Pair {
    fn new(neighbor_of_the_called: Via<port::Num>) -> Self {
        let start = Instant::now();
        let node = |addresses, at, role| FlexnetNode {
            addresses,
            neighbors: vec![FlexnetNeighbor { at, role, rules: Rules::Strict }],
        };
        let caller = node(kz2x_3_to_9(), at("N7LEM", VHF), Role::Active);
        let called = node(n7lem_0_to_7(), neighbor_of_the_called, Role::Passive);
        Self::of(start, Station::new(caller, start), Station::new(called, start))
    }

    fn of(start: Instant, caller: Station, called: Station) -> Self {
        Self { start, caller, called, to_caller: Air::default(), to_called: Air::default() }
    }

    fn finding_each_other() -> Self {
        let start = Instant::now();
        let station = |addresses, other| {
            let node = FlexnetNode { addresses, neighbors: Vec::new() };
            let versions = BTreeMap::from([(id(other), Version::V20)]);
            Station::on_ports(node, start, |mac| {
                mac.finding_flexnet_neighbors().with_peer_versions(versions.clone())
            })
        };
        let caller = station(kz2x_3_to_9(), "N7LEM");
        let called = station(n7lem_0_to_7(), "KZ2X-3");
        Self::of(start, caller, called)
    }

    fn joined_for(ticks: u32) -> Self {
        let mut pair = Self::new(at("KZ2X-3", VHF));
        pair.run(0..ticks);
        pair
    }

    fn run(&mut self, ticks: std::ops::Range<u32>) {
        for ticks in ticks {
            let now = self.start + TICK * ticks;
            self.to_called.deliver(ticks, &self.called);
            self.to_caller.deliver(ticks, &self.caller);
            self.caller.step(now);
            self.called.step(now);
            self.to_called.carry(ticks, self.caller.sent(VHF));
            self.to_caller.carry(ticks, self.called.sent(VHF));
        }
    }
}

fn kz2x_3_to_9() -> Addresses {
    Addresses { callsign: who("KZ2X"), ssids: ssids(Ssid::S3, Ssid::S9) }
}

fn n7lem_0_to_7() -> Addresses {
    Addresses { callsign: who("N7LEM"), ssids: ssids(Ssid::S0, Ssid::S7) }
}

#[test]
fn two_nodes_learn_each_others_range_at_the_cost_their_probes_measure() {
    let nodes = Pair::joined_for(200);
    let known = [destination("N7LEM", (Ssid::S0, Ssid::S7), 8, at("N7LEM", VHF))];
    assert_eq!(nodes.caller.flexnet.destinations(), known);
    let known = [destination("KZ2X", (Ssid::S3, Ssid::S9), 9, at("KZ2X-3", VHF))];
    assert_eq!(nodes.called.flexnet.destinations(), known);
}

fn told_flexnet_neighbors_speak_v20(mac: port::Mac) -> port::Mac {
    mac.with_peer_versions(BTreeMap::new()).with_flexnet_neighbors_version(Version::V20)
}

fn sabm_to_n7lem() -> Frame {
    Frame::command_u(id("N7LEM"), id("KZ2X-3"), Unnumbered::Sabm, Poll::Poll)
}

#[test]
fn the_link_to_a_neighbor_opens_with_sabm_when_flexnet_neighbors_are_said_to_speak_v20() {
    let start = Instant::now();
    let n7lem = FlexnetNeighbor { at: at("N7LEM", VHF), role: Role::Active, rules: Rules::Strict };
    let node = FlexnetNode { addresses: kz2x_3_to_9(), neighbors: vec![n7lem] };
    let mut station = Station::on_ports(node, start, told_flexnet_neighbors_speak_v20);
    station.step(start);
    assert_eq!(read(&station.sent(VHF)), [sabm_to_n7lem()]);
}

#[test]
fn the_link_to_a_found_neighbor_opens_with_sabm_when_flexnet_neighbors_are_said_to_speak_v20() {
    let start = Instant::now();
    let node = FlexnetNode { addresses: kz2x_3_to_9(), neighbors: Vec::new() };
    let mut station = Station::on_ports(node, start, |mac| {
        told_flexnet_neighbors_speak_v20(mac).finding_flexnet_neighbors()
    });
    let announcement_of = |call| Frame::ui(id("FLXNET"), id(call), &[], Pid::FlexNet, b"");
    station.step(start);
    assert_eq!(read(&station.sent(VHF)), [announcement_of("KZ2X-3")]);

    station.switch.route_frame(VHF, &announcement_of("N7LEM").encode());
    station.step(start + TICK);
    assert_eq!(read(&station.sent(VHF)), [announcement_of("KZ2X-3")]);
    station.step(start + TICK * 4);
    assert_eq!(read(&station.sent(VHF)), [sabm_to_n7lem()]);
}

fn known_to(station: &Station) -> Vec<Addresses> {
    station.flexnet.destinations().iter().map(|known| known.addresses).collect()
}

#[test]
fn two_nodes_with_no_neighbor_configured_find_each_other_and_join() {
    let mut nodes = Pair::finding_each_other();
    nodes.run(0..200);
    let (n7lem, kz2x) = (at("N7LEM", VHF), at("KZ2X-3", VHF));
    let [to_n7lem] = nodes.caller.flexnet.destinations()[..] else {
        panic!("one destination: {:?}", nodes.caller.flexnet.destinations());
    };
    assert_eq!((to_n7lem.addresses, to_n7lem.via), (n7lem_0_to_7(), n7lem));
    let [to_kz2x] = nodes.called.flexnet.destinations()[..] else {
        panic!("one destination: {:?}", nodes.called.flexnet.destinations());
    };
    assert_eq!((to_kz2x.addresses, to_kz2x.via), (kz2x_3_to_9(), kz2x));
    assert_eq!(nodes.caller.switch.link_count(), 1);
    assert_eq!(nodes.called.switch.link_count(), 1);

    nodes.run(200..4000);
    assert_eq!(known_to(&nodes.caller), [n7lem_0_to_7()]);
    assert_eq!(known_to(&nodes.called), [kz2x_3_to_9()]);
}

fn data_of(tapped: &Tapped) -> (LinkKey, &[u8]) {
    (tapped.key, &tapped.data)
}

#[test]
fn two_nodes_carry_netrom_and_flexnet_over_one_link() {
    let mut nodes = Pair::joined_for(200);
    let to_n7lem = LinkKey::between(VHF, "N7LEM", "KZ2X-3");
    let to_kz2x = LinkKey::between(VHF, "KZ2X-3", "N7LEM");
    let caller = nodes.caller.switch.ride(&to_n7lem, Owner::Netrom).expect("FlexNet's link");
    nodes.run(200..210);
    caller.send(Pid::NetRom, Bytes::from_static(b"to N7LEM")).unwrap();
    nodes.run(210..220);
    let heard = nodes.called.tapped_for_netrom();
    assert_eq!(data_of(&heard), (to_kz2x, &b"to N7LEM"[..]));
    let called = heard.session.expect("the first frame brings an end of the link");
    called.send(Pid::NetRom, Bytes::from_static(b"to KZ2X-3")).unwrap();
    nodes.run(220..230);
    assert_eq!(data_of(&nodes.caller.tapped_for_netrom()), (to_n7lem, &b"to KZ2X-3"[..]));

    nodes.run(230..400);
    assert_eq!(nodes.caller.switch.link_count(), 1);
    assert_eq!(nodes.called.switch.link_count(), 1);
    assert_eq!(known_to(&nodes.caller), [n7lem_0_to_7()]);
    assert_eq!(known_to(&nodes.called), [kz2x_3_to_9()]);
}

#[test]
fn a_flexnet_fault_starts_a_shared_link_over_and_netrom_stays_on_it() {
    let mut nodes = Pair::joined_for(200);
    let to_n7lem = LinkKey::between(VHF, "N7LEM", "KZ2X-3");
    let caller = nodes.caller.switch.ride(&to_n7lem, Owner::Netrom).expect("FlexNet's link");
    nodes.run(200..210);
    caller.send(Pid::NetRom, Bytes::from_static(b"before")).unwrap();
    nodes.run(210..220);
    let called = nodes.called.tapped_for_netrom().session.expect("an end of the link");

    called.send(Pid::FlexNet, Bytes::from_static(ENTRIES_WITH_A_PLUS)).unwrap();
    nodes.run(220..226);
    assert_eq!(known_to(&nodes.caller), []);
    nodes.run(226..500);
    assert_eq!(known_to(&nodes.caller), [n7lem_0_to_7()]);
    assert_eq!(known_to(&nodes.called), [kz2x_3_to_9()]);

    caller.send(Pid::NetRom, Bytes::from_static(b"after")).unwrap();
    nodes.run(500..510);
    assert_eq!(&nodes.called.tapped_for_netrom().data[..], b"after");
}

#[test]
fn a_neighbor_that_says_no_hello_loses_flexnet_and_netrom_keeps_the_link() {
    let mut nodes = Pair::new(at("W1AW", VHF));
    let (to_n7lem, to_kz2x) = (at("N7LEM", VHF), at("KZ2X-3", VHF));
    nodes.called.switch.neighbors_are(Owner::Netrom, [to_kz2x].into());
    nodes.run(0..20);
    let up = nodes.called.netrom.try_recv();
    assert!(matches!(up, Ok(FromLink::Up(_, CameUp::Answered))));

    let key = LinkKey { port: VHF, remote: to_n7lem.id, local: id("KZ2X-3") };
    let mut caller = nodes.caller.switch.ride(&key, Owner::Netrom).expect("FlexNet's link");
    nodes.run(20..30);
    caller.send(Pid::NetRom, Bytes::from_static(b"before")).unwrap();
    nodes.run(30..40);
    let before = nodes.called.tapped_for_netrom();
    assert_eq!(&before.data[..], b"before");
    let _called = before.session.expect("an end of the link");
    nodes.run(40..590);
    assert_eq!(nodes.caller.flexnet.links.listed().len(), 1);

    nodes.run(590..700);
    assert_eq!(nodes.caller.flexnet.links.listed(), []);
    caller.send(Pid::NetRom, Bytes::from_static(b"after")).unwrap();
    nodes.run(700..710);
    assert_eq!(&nodes.called.tapped_for_netrom().data[..], b"after");
    let said: Vec<Received> = std::iter::from_fn(|| caller.read_now()).collect();
    let is_a_reset = |said: &Received| matches!(said, Received::Reset(_) | Received::Closed(_));
    assert!(!said.iter().any(is_a_reset), "{said:?}");
    assert_eq!(nodes.caller.switch.link_count(), 1);
    assert_eq!(nodes.called.switch.link_count(), 1);
}

#[test]
fn a_call_from_one_node_to_an_address_in_the_others_range_is_answered_there() {
    let mut nodes = Pair::joined_for(200);
    let service = Address::Station(id("N7LEM-5"));
    let (_listener, calls) =
        nodes.called.switch.listeners().open(Kind::Ax25, service, Ports::Every);

    let source = id("KZ2X-7");
    let dial = Dial {
        destination: id("N7LEM-5"),
        ssid: None,
        via: Path::DIRECT,
        port: None,
        mode: None,
        options: Settings::new(vec![Setting::Version(urf::ax25::wire::Version::V2_0)]).unwrap(),
        behalf: None,
    };
    let switch = &nodes.caller.switch;
    let described = switch.mac(VHF).expect("the one port").described();
    let ports = [route::Port { num: VHF, address: Some(id("KZ2X")), described }];
    let node = nodes.caller.handle.node();
    let reached = nodes.caller.flexnet.resolve(dial.destination);
    let reached = reached.map(|reached| ByFlexnet { node, reached });
    let route = Route::of(source, &dial, false, &ports, &[], reached).expect("a route");
    assert_eq!(route, Route::Port { port: VHF, repeated: None, via: Path::DIRECT });
    let placed = route.place(switch, source, &dial, None, None, IfLinked::Ride);
    let mut dialed = placed.expect("a call placed");

    nodes.run(200..210);
    let _answered = calls.accept_held();
    nodes.run(210..220);
    let said: Vec<Received> = std::iter::from_fn(|| dialed.read_now()).collect();
    assert!(
        said.iter().any(|said| matches!(said, Received::Connected(session::Established::Ax25(_)))),
        "{said:?}"
    );
}

#[test]
fn a_station_calls_through_one_node_to_a_station_behind_the_other() {
    let mut nodes = Pair::joined_for(200);
    let (user, far) = (id("W1AW"), id("VK2DOT"));
    let beacon = Frame::ui(id("BEACON"), far, &[], Pid::NoLayer3, b"here");
    nodes.called.switch.route_frame(UHF, &beacon.encode());

    let sabm = |hops: Hops| {
        along(Frame::command_u(far, user, Unnumbered::Sabm, Poll::Poll), hops).encode()
    };
    let from_user: Hops = &[("KZ2X-3", false), ("N7LEM", false)];
    let to_far: Hops = &[("KZ2X-3", true), ("N7LEM", true)];
    nodes.caller.switch.route_frame(UHF, &sabm(from_user));
    nodes.run(200..210);
    assert_eq!(nodes.called.sent(UHF), [sabm(to_far)]);
    assert_eq!(nodes.caller.sent(UHF), Vec::<Bytes>::new());

    let ua = |hops: Hops| {
        along(Frame::response_u(user, far, Unnumbered::Ua, Final::Final), hops).encode()
    };
    let from_far: Hops = &[("N7LEM", false), ("KZ2X-3", false)];
    nodes.called.switch.route_frame(UHF, &ua(from_far));
    nodes.run(210..220);
    assert_eq!(nodes.caller.sent(UHF), [ua(&[("N7LEM", true), ("KZ2X-3", true)])]);

    let (zero, info) = (Seq::zero(Modulus::Mod8), Bytes::from_static(b"hello"));
    let hello = Frame::command_i(far, user, zero, zero, Poll::NoPoll, Pid::NoLayer3, info.clone());
    nodes.caller.switch.route_frame(UHF, &along(hello, from_user).encode());
    nodes.run(220..230);
    assert_eq!(told(&read(&nodes.called.sent(UHF))), [(Pid::NoLayer3, info)]);
}
