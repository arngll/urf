// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use protocol::ax25::Version;

use super::*;
use crate::sim_tests::Stepped;
use crate::switch::Management;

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

#[test]
fn two_nodes_learn_each_others_range_at_the_cost_their_probes_measure() {
    let start = Instant::now();
    let node = |callsign, ssids, at, role| FlexnetNode {
        addresses: Addresses { callsign: who(callsign), ssids },
        neighbors: vec![FlexnetNeighbor { at, role }],
    };
    let (kz2x, n7lem) = (at("KZ2X-3", VHF), at("N7LEM", VHF));
    let to_n7lem = node("KZ2X", ssids(Ssid::S3, Ssid::S9), n7lem, Role::Active);
    let to_kz2x = node("N7LEM", ssids(Ssid::S0, Ssid::S7), kz2x, Role::Passive);
    let mut caller = Station::new(to_n7lem, start);
    let mut called = Station::new(to_kz2x, start);
    let (mut to_called, mut to_caller) = (Air::default(), Air::default());

    for ticks in 0..200 {
        let now = start + TICK * ticks;
        to_called.deliver(ticks, &called);
        to_caller.deliver(ticks, &caller);
        caller.step(now);
        called.step(now);
        to_called.carry(ticks, caller.sent());
        to_caller.carry(ticks, called.sent());
    }

    let known = [destination("N7LEM", (Ssid::S0, Ssid::S7), 8, n7lem)];
    assert_eq!(caller.flexnet.destinations(), known);
    let known = [destination("KZ2X", (Ssid::S3, Ssid::S9), 9, kz2x)];
    assert_eq!(called.flexnet.destinations(), known);
}
