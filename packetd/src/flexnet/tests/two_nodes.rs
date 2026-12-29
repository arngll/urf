// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use protocol::ax25::Version;
use urf::ax25::wire::{Dial, Path, Setting};
use urf::packet::wire::Settings;

use super::*;
use crate::api::route::{self, Route};
use crate::listener::{Address, Kind, Ports};
use crate::sim_tests::Stepped;
use crate::switch::{IfLinked, Management};

const TICKS_ON_THE_AIR: u32 = 3;

struct Station {
    flexnet: Flexnet,
    _handle: Handle,
    switch: switch::Handle,
    management: Management,
    asked: crossbeam_channel::Receiver<Asked>,
    links: Stepped,
    wire: crossbeam_channel::Receiver<port::Leaving>,
}

impl Station {
    fn new(node: FlexnetNode, now: Instant) -> Self {
        let [neighbor] = node.neighbors[..] else {
            panic!("one neighbor");
        };
        let own = id(&node.addresses.callsign);
        let (wire_tx, wire) = crossbeam_channel::unbounded();
        let versions = BTreeMap::from([(neighbor.at.id, Version::V20)]);
        let mac = port::Mac::for_tests("vhf", own, wire_tx).with_peer_versions(versions);
        mac.answer(port::Answers {
            address: Some(own),
            layer3: [(Owner::Flexnet, node.addresses.lowest())].into(),
            ..port::Answers::default()
        });
        let ports = Arc::new(BTreeMap::from([(VHF, Arc::new(mac))]));
        let (switch, asked) = switch::Handle::new(ports, own);
        let (tap_tx, tap) = crossbeam_channel::unbounded();
        let taps = switch::Taps([(Owner::Flexnet, tap_tx)].into());
        let switch = switch.with_taps(taps);
        switch.neighbors_are(Owner::Flexnet, [neighbor.at].into());
        let (handle, flexnet) = build(Setup { switch: switch.clone(), node, tap }, now);
        let management = Management::new(switch.clone());
        Self { flexnet, _handle: handle, switch, management, asked, links: Stepped::new(now), wire }
    }

    fn step(&mut self, now: Instant) {
        for _ in 0..4 {
            for command in self.asked.try_iter() {
                self.management.manage(&mut self.links, command);
            }
            self.links.step(now);
            self.step_flexnet(now);
        }
    }

    fn step_flexnet(&mut self, now: Instant) {
        loop {
            let picked = self.flexnet.poll();
            let idle = matches!(picked, Picked::Nothing);
            assert!(self.flexnet.step(picked, now));
            if idle {
                return;
            }
        }
    }

    fn sent(&self) -> Vec<Bytes> {
        self.wire.try_iter().map(|leaving| leaving.frame).collect()
    }
}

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
    fn joined_for(ticks: u32) -> Self {
        let start = Instant::now();
        let node = |callsign, ssids, at, role| FlexnetNode {
            addresses: Addresses { callsign: who(callsign), ssids },
            neighbors: vec![FlexnetNeighbor { at, role }],
        };
        let to_n7lem = node("KZ2X", ssids(Ssid::S3, Ssid::S9), at("N7LEM", VHF), Role::Active);
        let to_kz2x = node("N7LEM", ssids(Ssid::S0, Ssid::S7), at("KZ2X-3", VHF), Role::Passive);
        let mut pair = Self {
            start,
            caller: Station::new(to_n7lem, start),
            called: Station::new(to_kz2x, start),
            to_caller: Air::default(),
            to_called: Air::default(),
        };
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
            self.to_called.carry(ticks, self.caller.sent());
            self.to_caller.carry(ticks, self.called.sent());
        }
    }
}

#[test]
fn two_nodes_learn_each_others_range_at_the_cost_their_probes_measure() {
    let nodes = Pair::joined_for(200);
    let known = [destination("N7LEM", (Ssid::S0, Ssid::S7), 8, at("N7LEM", VHF))];
    assert_eq!(nodes.caller.flexnet.destinations(), known);
    let known = [destination("KZ2X", (Ssid::S3, Ssid::S9), 9, at("KZ2X-3", VHF))];
    assert_eq!(nodes.called.flexnet.destinations(), known);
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
    let reached = nodes.caller.flexnet.resolve(dial.destination);
    let route = Route::of(source, &dial, false, &ports, &[], reached).expect("a route");
    assert_eq!(route, Route::Port { port: VHF, via: Path::DIRECT });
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
