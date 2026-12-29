// SPDX-License-Identifier: ISC

use std::sync::Arc;

use protocol::flexnet::Permits;
use protocol::flexnet::peer::Role;
use urf::ax25::codec::{Frame, Unnumbered};
use urf::station::testing::{id, who};
use urf::station::{Callsign, Ssid, SsidRange};
use urf_protocol::ax25::{Pid, Poll};

use super::*;
use crate::identity::FlexnetNeighbor;
use crate::served::Thread as _;
use crate::session::{self, Attachment, Closed, Received, Request};
use crate::switch::{Command as Asked, Served};

mod passing;
mod stations;
mod two_nodes;

const VHF: port::Num = port::num(1);
const UHF: port::Num = port::num(2);

const OUR_HELLO: &[u8] = b"09   \r";
const HELLO_UP_TO_15: &[u8] = b"0?   \r";
const HELLO_UP_TO_7: &[u8] = b"07   \r";
const PROBE: &[u8] = &{
    let mut probe = [b' '; 201];
    probe[0] = b'2';
    probe[200] = b'\r';
    probe
};

fn ssids(lowest: Ssid, highest: Ssid) -> SsidRange {
    SsidRange::new(lowest, highest).expect("the lowest first")
}

fn at(call: &str, port: port::Num) -> Via<port::Num> {
    Via { id: id(call), port }
}

fn destination(
    callsign: &str,
    (lowest, highest): (Ssid, Ssid),
    cost: u32,
    via: Via<port::Num>,
) -> Destination {
    Destination {
        addresses: Addresses { callsign: who(callsign), ssids: ssids(lowest, highest) },
        cost: NonZeroU32::new(cost).expect("a cost is at least 1"),
        via,
        held_down: false,
    }
}

fn link_up() -> Received {
    Received::Connected(session::Established::Loopback)
}

struct Link {
    key: LinkKey,
    end: Attachment,
}

impl Link {
    fn heard(&self) -> Vec<Vec<u8>> {
        let sent = |request| match request {
            Request::Data { pid: Pid::FlexNet, data } => data.to_vec(),
            other => panic!("FlexNet asked for {other:?}"),
        };
        self.end.all_asked().into_iter().map(sent).collect()
    }

    fn was_dropped(&self) -> bool {
        self.end.aborts().try_recv() == Ok(None)
    }
}

struct Node {
    flexnet: Flexnet,
    handle: Handle,
    switch: switch::Handle,
    asked: crossbeam_channel::Receiver<Asked>,
    start: Instant,
}

impl Node {
    fn new(neighbors: &[(Via<port::Num>, Role)]) -> Self {
        let node = Self::waiting(neighbors);
        node.switch.start_ports();
        node
    }

    fn waiting(neighbors: &[(Via<port::Num>, Role)]) -> Self {
        let range = Addresses { callsign: who("KZ2X"), ssids: ssids(Ssid::S3, Ssid::S9) };
        let mac = |name| {
            let (port_tx, _) = crossbeam_channel::unbounded();
            let mac = port::Mac::for_tests(name, id("KZ2X"), port_tx);
            mac.answer(port::Answers {
                address: Some(id("KZ2X")),
                layer3: [(Owner::Flexnet, id("KZ2X-3"))].into(),
                flexnet: Some(range),
                ..port::Answers::default()
            });
            Arc::new(mac)
        };
        let ports = Arc::new(BTreeMap::from([(VHF, mac("vhf")), (UHF, mac("uhf"))]));
        let (switch, asked) = switch::Handle::waiting(ports, id("KZ2X"));
        let (tap_tx, tap) = crossbeam_channel::unbounded();
        let taps = switch::Taps([(Owner::Flexnet, tap_tx)].into());
        let switch = switch.with_taps(taps);
        switch.neighbors_are(Owner::Flexnet, neighbors.iter().map(|(at, _)| *at).collect());
        let node = FlexnetNode {
            addresses: range,
            neighbors: neighbors.iter().map(|&(at, role)| FlexnetNeighbor { at, role }).collect(),
        };
        let start = Instant::now();
        let (handle, flexnet) =
            build(Setup { switch: switch.clone(), node, neighbors: Vec::new(), tap }, start);
        Self { flexnet, handle, switch, asked, start }
    }

    fn step(&mut self, ticks: u32, picked: Picked<FromLink, Command, ()>) {
        assert!(self.flexnet.step(picked, self.start + Duration::from_millis(100) * ticks));
    }

    fn at(&mut self, ticks: u32) {
        self.step(ticks, Picked::Nothing);
    }

    fn born(&self) -> Option<switch::Born> {
        self.asked.try_iter().find_map(|command| match command {
            Asked::NewLink(born) => Some(born),
            _ => None,
        })
    }

    fn placed(&self) -> Option<Link> {
        let born = self.born()?;
        let Served::Layer3(switch::Owner::Flexnet, end) = *born.served else {
            panic!("a link for FlexNet");
        };
        Some(Link { key: born.key, end })
    }

    fn answers_a_call_from(&mut self, ticks: u32, caller: Via<port::Num>) -> Link {
        let sabm = Frame::command_u(id("KZ2X-3"), caller.id, Unnumbered::Sabm, Poll::Poll);
        self.switch.route_frame(caller.port, &sabm.encode());
        let born = self.born().expect("a link that answers the neighbor");
        self.step(ticks, Picked::Tap(FromLink::Up(born.key, CameUp::Answered)));
        let Ok(Served::Layer3(switch::Owner::Flexnet, end)) = born.inbox.attach.try_recv() else {
            panic!("FlexNet takes the link");
        };
        end.say(link_up());
        self.at(ticks);
        Link { key: born.key, end }
    }

    fn hears(&mut self, ticks: u32, link: &Link, octets: &'static [u8]) {
        let tapped = Tapped { key: link.key, data: Bytes::from_static(octets), session: None };
        self.step(ticks, Picked::Tap(FromLink::Frame(tapped)));
    }

    fn exchanges_with(&mut self, neighbor: Via<port::Num>) -> Link {
        self.exchanges_from(10, neighbor)
    }

    fn exchanges_from(&mut self, called: u32, neighbor: Via<port::Num>) -> Link {
        let link = self.answers_a_call_from(called, neighbor);
        self.at(called + 1);
        assert_eq!(link.heard(), [OUR_HELLO]);
        self.hears(called + 5, &link, HELLO_UP_TO_15);
        assert_eq!(link.heard(), [PROBE]);
        self.hears(called + 10, &link, b"15\r");
        assert_eq!(link.heard(), Vec::<Vec<u8>>::new());
        link
    }

    fn answer<T>(&mut self, ask: impl AsyncFnOnce(Handle) -> T) -> T {
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
        let handle = self.handle.clone();
        let now = self.flexnet.now;
        runtime.block_on(async {
            let step = async {
                tokio::task::yield_now().await;
                assert!(self.flexnet.step(self.flexnet.poll(), now));
            };
            tokio::join!(ask(handle), step).0
        })
    }

    fn destinations(&mut self) -> Vec<Destination> {
        self.answer(async |handle| handle.destinations().await).expect("the thread runs")
    }

    fn resolves(&mut self, address: &str) -> Option<Reached> {
        let address = id(address);
        self.answer(async move |handle| handle.resolve(address).await).expect("the thread runs")
    }
}

#[test]
fn a_neighbor_whose_link_we_place_is_greeted_after_its_hello_and_probed_50_ticks_later() {
    let n7lem = at("N7LEM", VHF);
    let mut node = Node::new(&[(n7lem, Role::Active)]);
    node.at(0);
    let link = node.placed().expect("a link placed");
    assert_eq!(link.key, LinkKey::between(VHF, "N7LEM", "KZ2X-3"));
    link.end.say(link_up());
    node.at(4);
    assert_eq!(link.heard(), Vec::<Vec<u8>>::new());

    node.hears(5, &link, HELLO_UP_TO_7);
    assert_eq!(link.heard(), [OUR_HELLO]);
    node.at(54);
    assert_eq!(link.heard(), Vec::<Vec<u8>>::new());
    node.at(55);
    assert_eq!(link.heard(), [PROBE]);
    assert_eq!(node.destinations(), []);

    node.hears(61, &link, b"16\r");
    let known = [destination("N7LEM", (Ssid::S0, Ssid::S7), 7, n7lem)];
    assert_eq!(node.destinations(), known);
}

#[test]
fn a_neighbor_we_only_answer_is_never_called_and_is_greeted_and_probed_at_once() {
    let db0fhn = at("DB0FHN", UHF);
    let mut node = Node::new(&[(db0fhn, Role::Passive)]);
    node.at(0);
    node.at(9);
    assert!(node.placed().is_none());

    let link = node.answers_a_call_from(10, db0fhn);
    assert_eq!(link.key, LinkKey::between(UHF, "DB0FHN", "KZ2X-3"));
    node.at(11);
    assert_eq!(link.heard(), [OUR_HELLO]);
    node.hears(15, &link, HELLO_UP_TO_15);
    assert_eq!(link.heard(), [PROBE]);
    node.hears(16, &link, PROBE);
    assert_eq!(link.heard(), [b"10\r"]);
    node.hears(20, &link, b"15\r");
    assert_eq!(link.heard(), Vec::<Vec<u8>>::new());
    let known = [destination("DB0FHN", (Ssid::S0, Ssid::S15), 5, db0fhn)];
    assert_eq!(node.destinations(), known);
}

#[test]
fn what_a_neighbor_announces_is_read_and_resolves_to_the_neighbor_and_its_port() {
    let (db0fhn, w1aw) = (at("DB0FHN", UHF), at("W1AW", VHF));
    let mut node = Node::new(&[(w1aw, Role::Passive), (db0fhn, Role::Passive)]);
    let link = node.exchanges_with(db0fhn);
    node.hears(30, &link, b"3VK2DOT07123 HB9AJ 45450 \r");
    let known = [
        destination("DB0FHN", (Ssid::S0, Ssid::S15), 5, db0fhn),
        destination("HB9AJ", (Ssid::S4, Ssid::S5), 450, db0fhn),
        destination("VK2DOT", (Ssid::S0, Ssid::S7), 123, db0fhn),
    ];
    assert_eq!(node.destinations(), known);
    assert_eq!(node.resolves("VK2DOT-5"), Some(Reached::Through(db0fhn)));
    assert_eq!(node.resolves("HB9AJ-4"), Some(Reached::Through(db0fhn)));
    assert_eq!(node.resolves("DB0FHN"), Some(Reached::Directly(db0fhn)));
    assert_eq!(node.resolves("DB0FHN-12"), Some(Reached::Directly(db0fhn)));
    assert_eq!(node.resolves("VK2DOT-8"), None);
    assert_eq!(node.resolves("W1AW"), None);
}

#[test]
fn a_destination_that_is_held_down_is_resolved_to_the_route_it_has() {
    let db0fhn = at("DB0FHN", UHF);
    let mut node = Node::new(&[(db0fhn, Role::Passive)]);
    let link = node.exchanges_with(db0fhn);
    node.hears(30, &link, b"3VK2DOT07123 \r");
    node.hears(40, &link, b"3VK2DOT07150 \r");
    let held =
        Destination { held_down: true, ..destination("VK2DOT", (Ssid::S0, Ssid::S7), 150, db0fhn) };
    let neighbor = destination("DB0FHN", (Ssid::S0, Ssid::S15), 5, db0fhn);
    assert_eq!(node.destinations(), [neighbor, held]);
    assert_eq!(node.resolves("VK2DOT-5"), Some(Reached::Through(db0fhn)));
}

#[test]
fn a_neighbor_that_another_neighbor_reaches_at_less_cost_is_reached_through_it() {
    let (db0fhn, n7lem) = (at("DB0FHN", UHF), at("N7LEM", VHF));
    let mut node = Node::new(&[(db0fhn, Role::Passive), (n7lem, Role::Passive)]);
    let link = node.exchanges_from(10, db0fhn);
    let _to_n7lem = node.exchanges_from(30, n7lem);
    assert_eq!(node.resolves("N7LEM-4"), Some(Reached::Directly(n7lem)));
    node.hears(50, &link, b"3N7LEM 0?1 \r");
    assert_eq!(node.resolves("N7LEM-4"), Some(Reached::Through(db0fhn)));
}

#[test]
fn a_fault_drops_the_link_and_what_the_neighbor_said_is_forgotten() {
    let n7lem = at("N7LEM", VHF);
    let mut node = Node::new(&[(n7lem, Role::Passive)]);
    let link = node.exchanges_with(n7lem);
    assert_eq!(node.resolves("N7LEM-4"), Some(Reached::Directly(n7lem)));
    node.hears(30, &link, b"3VK2DOT07123 \r");
    assert!(link.was_dropped());
    assert_eq!(node.destinations(), []);
    assert_eq!(node.resolves("N7LEM-4"), None);

    let again = node.answers_a_call_from(31, n7lem);
    node.at(32);
    assert_eq!(again.heard(), [OUR_HELLO]);
}

#[test]
fn a_link_we_place_is_placed_again_1800_ticks_after_it_failed_or_went_down() {
    let n7lem = at("N7LEM", VHF);
    let mut node = Node::new(&[(n7lem, Role::Active)]);
    node.at(0);
    let first = node.placed().expect("a link placed");
    first.end.say(link_up());
    node.at(4);
    node.step(30, Picked::Tap(FromLink::AnotherPid(first.key)));
    assert!(first.was_dropped());
    node.at(1829);
    assert!(node.placed().is_none());
    node.at(1830);
    let second = node.placed().expect("a link placed again");
    assert_eq!(second.key, first.key);

    second.end.send_closed(Closed::Timeout);
    node.at(1900);
    node.at(3699);
    assert!(node.placed().is_none());
    node.at(3700);
    assert!(node.placed().is_some());
}

#[test]
fn a_link_that_does_not_come_up_in_600_ticks_is_dropped() {
    let mut node = Node::new(&[(at("N7LEM", VHF), Role::Active)]);
    node.at(0);
    let link = node.placed().expect("a link placed");
    node.at(600);
    assert!(!link.was_dropped());
    node.at(601);
    assert!(link.was_dropped());
}

#[test]
fn a_link_that_starts_over_begins_again_with_our_hello() {
    let db0fhn = at("DB0FHN", UHF);
    let mut node = Node::new(&[(db0fhn, Role::Passive)]);
    let link = node.exchanges_with(db0fhn);
    node.step(40, Picked::Tap(FromLink::Up(link.key, CameUp::StartedOver)));
    assert_eq!(link.heard(), [OUR_HELLO]);
    assert_eq!(node.destinations(), []);
    node.hears(45, &link, HELLO_UP_TO_15);
    assert_eq!(link.heard(), [PROBE]);
    assert!(!link.was_dropped());
}

#[test]
fn when_both_nodes_call_we_greet_without_waiting_whichever_we_hear_of_first() {
    let n7lem = at("N7LEM", VHF);
    let placed = || {
        let mut node = Node::new(&[(n7lem, Role::Active)]);
        node.at(0);
        let link = node.placed().expect("a link placed");
        (node, link)
    };
    let answered = |link: &Link| Picked::Tap(FromLink::Up(link.key, CameUp::Answered));

    let (mut node, link) = placed();
    node.step(3, answered(&link));
    link.end.say(link_up());
    node.at(4);
    assert_eq!(link.heard(), [OUR_HELLO]);

    let (mut node, link) = placed();
    link.end.say(link_up());
    node.at(4);
    assert_eq!(link.heard(), Vec::<Vec<u8>>::new());
    node.step(5, answered(&link));
    assert_eq!(link.heard(), [OUR_HELLO]);
}

#[test]
fn a_link_that_is_up_when_flexnet_starts_is_used_and_greeted_on() {
    let n7lem = at("N7LEM", VHF);
    let mut node = Node::new(&[(n7lem, Role::Active)]);
    let (entry, inbox) = switch::LinkEntry::new();
    let key = LinkKey::between(VHF, "N7LEM", "KZ2X-3");
    node.switch.insert_link(key, entry);
    node.at(0);
    assert!(node.placed().is_none());
    let Ok(Served::Layer3(switch::Owner::Flexnet, end)) = inbox.attach.try_recv() else {
        panic!("FlexNet takes the link");
    };
    end.say(link_up());
    node.at(1);
    assert_eq!(Link { key, end }.heard(), [OUR_HELLO]);
}

#[test]
fn a_frame_under_another_pid_fails_the_link() {
    let db0fhn = at("DB0FHN", UHF);
    let mut node = Node::new(&[(db0fhn, Role::Passive)]);
    let link = node.exchanges_with(db0fhn);
    node.step(30, Picked::Tap(FromLink::AnotherPid(link.key)));
    assert!(link.was_dropped());
    assert_eq!(node.destinations(), []);
}

#[test]
fn a_message_that_cannot_be_read_changes_nothing() {
    let db0fhn = at("DB0FHN", UHF);
    let mut node = Node::new(&[(db0fhn, Role::Passive)]);
    let link = node.exchanges_with(db0fhn);
    for octets in [&b"6relay\r"[..], b"1x\r", b"3VK2DOT07 \r", b""] {
        node.hears(30, &link, octets);
    }
    assert_eq!(link.heard(), Vec::<Vec<u8>>::new());
    assert!(!link.was_dropped());
    let known = [destination("DB0FHN", (Ssid::S0, Ssid::S15), 5, db0fhn)];
    assert_eq!(node.destinations(), known);
}

#[test]
fn a_message_from_a_station_that_is_no_neighbor_or_at_another_address_is_dropped() {
    let db0fhn = at("DB0FHN", UHF);
    let mut node = Node::new(&[(db0fhn, Role::Passive)]);
    for key in [
        LinkKey::between(UHF, "W1AW", "KZ2X-3"),
        LinkKey::between(VHF, "DB0FHN", "KZ2X-3"),
        LinkKey::between(UHF, "DB0FHN", "KZ2X"),
    ] {
        let (end, session) = session::attach();
        let data = Bytes::from_static(HELLO_UP_TO_15);
        let tapped = Tapped { key, data, session: Some(session) };
        node.step(10, Picked::Tap(FromLink::Frame(tapped)));
        assert!(end.gone());
        node.at(11);
        assert_eq!(Link { key, end }.heard(), Vec::<Vec<u8>>::new());
    }
}

#[test]
fn nothing_is_announced_to_any_neighbor_though_the_table_would_owe_it() {
    let [db0fhn, n7lem, w1aw] = [at("DB0FHN", UHF), at("N7LEM", VHF), at("W1AW", VHF)];
    let mut node = Node::new(&[db0fhn, n7lem, w1aw].map(|at| (at, Role::Passive)));
    let from_db0fhn = node.exchanges_from(10, db0fhn);
    let from_n7lem = node.exchanges_from(30, n7lem);
    let from_w1aw = node.exchanges_from(50, w1aw);
    node.hears(70, &from_db0fhn, b"3VK2DOT07123 \r");
    let permits = Permits { new_routes: true, lower_costs: true };
    let owed: Vec<Callsign> =
        node.flexnet.table.owed(n7lem.id, permits).iter().map(|entry| entry.callsign).collect();
    assert_eq!(owed, [who("DB0FHN"), who("VK2DOT"), who("W1AW")]);

    for ticks in 71..300 {
        node.at(ticks);
    }
    for link in [&from_db0fhn, &from_n7lem, &from_w1aw] {
        assert_eq!(link.heard(), Vec::<Vec<u8>>::new());
    }
    node.hears(300, &from_n7lem, b"3+\r");
    assert_eq!(from_n7lem.heard(), [b"3-\r"]);
    node.hears(301, &from_db0fhn, b"3-\r");
    assert_eq!(from_db0fhn.heard(), [b"3-\r"]);
}

#[test]
fn no_link_is_placed_before_the_ports_are_started() {
    let mut node = Node::waiting(&[(at("N7LEM", VHF), Role::Active)]);
    node.at(0);
    node.at(50);
    assert!(node.placed().is_none());
    node.switch.start_ports();
    node.at(51);
    assert!(node.placed().is_some());
}

#[test]
fn a_node_told_to_quiesce_says_when_it_has_nothing_to_send_and_places_no_link() {
    let mut node = Node::new(&[(at("N7LEM", VHF), Role::Active)]);
    let quiet = node.handle.quiesce();
    let asked = node.flexnet.poll();
    node.step(0, asked);
    assert_eq!(quiet.try_recv(), Ok(()));
    node.at(10);
    assert!(node.placed().is_none());
}

#[test]
fn a_node_told_to_shut_down_stops_and_lets_its_links_go() {
    let db0fhn = at("DB0FHN", UHF);
    let mut node = Node::new(&[(db0fhn, Role::Passive)]);
    let link = node.exchanges_with(db0fhn);
    node.handle.shutdown();
    let asked = node.flexnet.poll();
    assert!(!node.flexnet.step(asked, node.start + Duration::from_secs(3)));
    drop(node);
    assert!(link.end.gone());
}

#[test]
fn the_links_are_listed_from_the_nodes_address_under_flexnets_pid() {
    let db0fhn = at("DB0FHN", UHF);
    let mut node = Node::new(&[(db0fhn, Role::Passive)]);
    let link = node.exchanges_with(db0fhn);
    let links = node.answer(async |handle| handle.links().await).expect("the thread runs");
    let listed: Vec<(LinkKey, Pid)> = links.iter().map(|link| (link.key, link.pid)).collect();
    assert_eq!(listed, [(link.key, Pid::FlexNet)]);
}
