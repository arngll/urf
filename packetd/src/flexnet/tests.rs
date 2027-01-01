// SPDX-License-Identifier: ISC

use std::sync::Arc;

use protocol::flexnet::peer::Role;
use urf::ax25::codec::{Frame, Unnumbered};
use urf::packet::link::{Framing, Mode, Modulation};
use urf::station::testing::{id, who};
use urf::station::{Ssid, SsidRange};
use urf_protocol::ax25::{Pid, Poll};

use super::*;
use crate::identity::FlexnetNeighbor;
use crate::served::Thread as _;
use crate::session::{self, Attachment, Closed, Received, Request};
use crate::switch::{Command as Asked, Served};

mod finding;
mod passing;
mod relaxed;
mod stations;
mod two_nodes;

const VHF: port::Num = port::num(1);
const UHF: port::Num = port::num(2);

const OUR_HELLO: &[u8] = b"09   \r";
const HELLO_UP_TO_15: &[u8] = b"0?   \r";
const HELLO_UP_TO_7: &[u8] = b"07   \r";
const ENTRIES_WITH_A_PLUS: &[u8] = b"3VK2DOT07123 +\r";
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
    wires: BTreeMap<port::Num, crossbeam_channel::Receiver<port::Leaving>>,
    start: Instant,
}

impl Node {
    fn new(neighbors: &[(Via<port::Num>, Role)]) -> Self {
        let node = Self::waiting(neighbors);
        node.switch.start_ports();
        node
    }

    fn waiting(neighbors: &[(Via<port::Num>, Role)]) -> Self {
        Self::waiting_on(neighbors, |_, mac| mac)
    }

    fn waiting_on(
        neighbors: &[(Via<port::Num>, Role)],
        set: impl Fn(port::Num, port::Mac) -> port::Mac,
    ) -> Self {
        let strict = |&(at, role)| FlexnetNeighbor { at, role, rules: Rules::Strict };
        Self::waiting_for(neighbors.iter().map(strict).collect(), set)
    }

    fn waiting_for(
        neighbors: Vec<FlexnetNeighbor>,
        set: impl Fn(port::Num, port::Mac) -> port::Mac,
    ) -> Self {
        let range = Addresses { callsign: who("KZ2X"), ssids: ssids(Ssid::S3, Ssid::S9) };
        let port = |(num, name)| {
            let (wire_tx, wire) = crossbeam_channel::unbounded();
            let mac = set(num, port::Mac::for_tests(name, id("KZ2X"), wire_tx));
            mac.answer(port::Answers {
                address: Some(id("KZ2X")),
                layer3: [(Owner::Flexnet, id("KZ2X-3"))].into(),
                flexnet: Some(range),
                ..port::Answers::default()
            });
            ((num, Arc::new(mac)), (num, wire))
        };
        let (ports, wires): (BTreeMap<_, _>, BTreeMap<_, _>) =
            [(VHF, "vhf"), (UHF, "uhf")].into_iter().map(port).unzip();
        let ports = Arc::new(ports);
        let (switch, asked) = switch::Handle::waiting(ports, id("KZ2X"));
        let (tap_tx, tap) = crossbeam_channel::unbounded();
        let taps = switch::Taps([(Owner::Flexnet, tap_tx.into())].into());
        let switch = switch.with_taps(taps);
        let node = FlexnetNode { addresses: range, neighbors };
        let start = Instant::now();
        let (handle, flexnet) =
            build(Setup { switch: switch.clone(), node, neighbors: Vec::new(), tap }, start);
        Self { flexnet, handle, switch, asked, wires, start }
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
fn a_port_knows_a_neighbors_range_from_its_hello_until_its_link_fails() {
    let n7lem = at("N7LEM", VHF);
    let mut node = Node::new(&[(n7lem, Role::Passive)]);
    let vhf = Arc::clone(node.switch.mac(VHF).expect("the port"));
    let il2p = Mode { modulation: Modulation::Afsk1200, framing: Framing::Il2p };
    vhf.neighbors_are(BTreeMap::from([(n7lem.id, port::Neighbor::sent_to_in(il2p))]));
    let mode_to_n7lem_4 = || vhf.mode_to(Some(id("N7LEM-4")), None);
    let default = vhf.mode_to(None, None);
    assert_eq!(mode_to_n7lem_4(), default);

    let link = node.exchanges_with(n7lem);
    assert_eq!(mode_to_n7lem_4(), Some(il2p));
    node.step(40, Picked::Tap(FromLink::Up(link.key, CameUp::StartedOver)));
    assert_eq!(mode_to_n7lem_4(), default);
    node.hears(45, &link, HELLO_UP_TO_15);
    assert_eq!(mode_to_n7lem_4(), Some(il2p));
    node.hears(50, &link, ENTRIES_WITH_A_PLUS);
    assert!(link.was_dropped());
    assert_eq!(mode_to_n7lem_4(), default);
}

#[test]
fn a_link_we_place_is_placed_again_1800_ticks_after_it_failed_or_went_down() {
    let n7lem = at("N7LEM", VHF);
    let mut node = Node::new(&[(n7lem, Role::Active)]);
    node.at(0);
    let first = node.placed().expect("a link placed");
    first.end.say(link_up());
    node.at(4);
    node.hears(30, &first, HELLO_UP_TO_7);
    node.hears(30, &first, ENTRIES_WITH_A_PLUS);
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

struct Silent {
    node: Node,
    key: LinkKey,
    inbox: switch::Inbox,
}

impl Silent {
    fn left_at_601() -> Self {
        let mut node = Node::new(&[(at("N7LEM", VHF), Role::Active)]);
        let (entry, inbox) = switch::LinkEntry::new();
        let key = LinkKey::between(VHF, "N7LEM", "KZ2X-3");
        node.switch.insert_link(key, entry);
        node.at(0);
        let mut silent = Self { node, key, inbox };
        let link = silent.taken().expect("FlexNet takes the link");
        link.end.say(link_up());
        silent.node.at(1);
        assert_eq!(link.heard(), [OUR_HELLO]);
        silent.node.at(600);
        assert!(!link.end.leaving());
        silent.node.at(601);
        assert!(link.end.leaving());
        assert!(!link.was_dropped());
        silent
    }

    fn taken(&self) -> Option<Link> {
        match self.inbox.attach.try_recv() {
            Ok(Served::Layer3(switch::Owner::Flexnet, end)) => Some(Link { key: self.key, end }),
            _ => None,
        }
    }
}

#[test]
fn a_link_whose_neighbor_says_no_hello_is_left_and_taken_up_again_1800_ticks_later() {
    let mut silent = Silent::left_at_601();
    silent.node.at(2400);
    assert!(silent.taken().is_none());
    silent.node.at(2401);
    let link = silent.taken().expect("FlexNet takes the link again");
    link.end.say(link_up());
    silent.node.at(2402);
    assert_eq!(link.heard(), Vec::<Vec<u8>>::new());
    silent.node.hears(2500, &link, HELLO_UP_TO_7);
    assert_eq!(link.heard(), [PROBE]);
}

#[test]
fn a_hello_on_a_link_flexnet_has_left_is_taken_and_not_answered_with_a_second() {
    let mut silent = Silent::left_at_601();
    let (end, session) = session::attach();
    end.say(link_up());
    let data = Bytes::from_static(HELLO_UP_TO_7);
    let tapped = Tapped { key: silent.key, data, session: Some(session) };
    silent.node.step(700, Picked::Tap(FromLink::Frame(tapped)));
    assert_eq!(Link { key: silent.key, end }.heard(), [PROBE]);
}

#[test]
fn a_link_flexnet_has_left_is_greeted_on_once_it_starts_over() {
    let mut silent = Silent::left_at_601();
    silent.node.step(700, Picked::Tap(FromLink::Up(silent.key, CameUp::Answered)));
    let link = silent.taken().expect("FlexNet takes the link again");
    link.end.say(link_up());
    silent.node.at(701);
    assert_eq!(link.heard(), [OUR_HELLO]);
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

struct Between {
    node: Node,
    from_db0fhn: Link,
    from_n7lem: Link,
}

impl Between {
    fn announcing_vk2dot() -> Self {
        let (db0fhn, n7lem) = (at("DB0FHN", UHF), at("N7LEM", VHF));
        let mut node = Node::new(&[(db0fhn, Role::Passive), (n7lem, Role::Passive)]);
        let from_db0fhn = node.exchanges_from(10, db0fhn);
        let from_n7lem = node.exchanges_from(30, n7lem);
        assert_eq!(from_db0fhn.heard(), [b"3+\r"]);
        node.at(49);
        assert_eq!(from_n7lem.heard(), Vec::<Vec<u8>>::new());
        node.at(50);
        assert_eq!(from_n7lem.heard(), [b"3DB0FHN0?12 \r"]);

        node.hears(60, &from_db0fhn, b"3VK2DOT07123 -\r");
        node.at(70);
        assert_eq!(from_n7lem.heard(), [b"3VK2DOT07145 \r"]);
        assert_eq!(from_db0fhn.heard(), [b"3N7LEM 0?12 \r"]);
        node.hears(80, &from_db0fhn, b"3+\r");
        assert_eq!(from_db0fhn.heard(), [b"3-\r"]);
        Self { node, from_db0fhn, from_n7lem }
    }

    fn db0fhn_says(&mut self, ticks: u32, octets: &'static [u8]) {
        self.node.hears(ticks, &self.from_db0fhn, octets);
    }
}

#[test]
fn a_neighbor_is_told_what_another_announced_at_its_cost_with_both_links_and_an_eighth() {
    let between = Between::announcing_vk2dot();
    assert_eq!(between.from_n7lem.heard(), Vec::<Vec<u8>>::new(), "each is announced once");
    assert_eq!(between.from_db0fhn.heard(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_cost_that_rises_is_announced_and_one_that_falls_during_the_hold_is_not() {
    let mut between = Between::announcing_vk2dot();
    between.db0fhn_says(90, b"3VK2DOT07150 \r");
    between.node.at(100);
    assert_eq!(between.from_n7lem.heard(), [b"3VK2DOT07175 \r"]);

    between.db0fhn_says(110, b"3VK2DOT07100 \r");
    for ticks in 111..300 {
        between.node.at(ticks);
    }
    assert_eq!(between.from_n7lem.heard(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_destination_that_is_lost_is_withdrawn_from_the_neighbor_it_was_announced_to() {
    let mut between = Between::announcing_vk2dot();
    between.db0fhn_says(90, b"3VK2DOT070 \r");
    between.node.at(100);
    assert_eq!(between.from_n7lem.heard(), [b"3VK2DOT070 \r"]);
    assert_eq!(between.from_db0fhn.heard(), Vec::<Vec<u8>>::new());
}

#[test]
fn a_neighbor_whose_link_fails_is_withdrawn_with_what_it_announced() {
    let mut between = Between::announcing_vk2dot();
    between.db0fhn_says(90, ENTRIES_WITH_A_PLUS);
    assert!(between.from_db0fhn.was_dropped());
    between.node.at(100);
    assert_eq!(between.from_n7lem.heard(), [b"3DB0FHN0?0 VK2DOT070 \r"]);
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
