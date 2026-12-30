// SPDX-License-Identifier: ISC

use super::*;

const ANNOUNCEMENT: &[u8] = &[
    0x8C, 0x98, 0xB0, 0x9C, 0x8A, 0xA8, 0xE0, 0x96, 0xB4, 0x64, 0xB0, 0x40, 0x40, 0x67, 0x03, 0xCE,
];

impl Node {
    fn finding(neighbors: &[(Via<port::Num>, Role)], ports: &[port::Num]) -> Self {
        let node = Self::waiting_on(neighbors, |port, mac| {
            if ports.contains(&port) { mac.finding_flexnet_neighbors() } else { mac }
        });
        node.switch.start_ports();
        node
    }

    fn finding_on_vhf() -> Self {
        let mut node = Self::finding(&[], &[VHF]);
        node.at(0);
        assert_eq!(node.sent(VHF), [ANNOUNCEMENT]);
        node
    }

    fn sent(&self, port: port::Num) -> Vec<Bytes> {
        self.wires[&port].try_iter().map(|leaving| leaving.frame).collect()
    }

    fn hears_announcement(&mut self, ticks: u32, from: Via<port::Num>) {
        let announcement = Frame::ui(id("FLXNET"), from.id, &[], Pid::FlexNet, b"");
        self.switch.route_frame(from.port, &announcement.encode());
        let picked = self.flexnet.poll();
        self.step(ticks, picked);
    }

    fn has_neighbor(&self, neighbor: Via<port::Num>) -> bool {
        let mac = self.switch.mac(neighbor.port).expect("the port");
        mac.neighbor_of(neighbor.id) == Some(neighbor.id)
            && self.switch.is_neighbor_of(Owner::Flexnet, &neighbor)
    }
}

const NOTHING: [&[u8]; 0] = [];

#[test]
fn a_port_that_finds_neighbors_announces_the_node_when_the_ports_start_and_every_3000_ticks() {
    let mut node =
        Node::waiting_on(
            &[],
            |port, mac| {
                if port == VHF { mac.finding_flexnet_neighbors() } else { mac }
            },
        );
    node.at(0);
    node.at(4);
    assert_eq!(node.sent(VHF), NOTHING);
    node.switch.start_ports();
    node.at(5);
    assert_eq!(node.sent(VHF), [ANNOUNCEMENT]);
    node.at(3004);
    assert_eq!(node.sent(VHF), NOTHING);
    node.at(3005);
    assert_eq!(node.sent(VHF), [ANNOUNCEMENT]);
    assert_eq!(node.sent(UHF), NOTHING);
}

#[test]
fn an_announcement_from_a_new_station_makes_it_a_neighbor_and_is_answered_once() {
    let mut node = Node::finding_on_vhf();
    let n7lem = at("N7LEM", VHF);
    assert!(!node.has_neighbor(n7lem));
    node.hears_announcement(100, n7lem);
    assert_eq!(node.sent(VHF), [ANNOUNCEMENT]);
    assert_eq!(node.sent(UHF), NOTHING);
    assert!(node.has_neighbor(n7lem));

    node.hears_announcement(200, n7lem);
    assert_eq!(node.sent(VHF), NOTHING);
    assert!(node.has_neighbor(n7lem));
}

#[test]
fn the_link_to_a_found_neighbor_that_sorts_higher_is_placed_3_ticks_after_its_announcement() {
    let mut node = Node::finding_on_vhf();
    node.hears_announcement(100, at("N7LEM", VHF));
    node.at(102);
    assert!(node.placed().is_none());
    node.at(103);
    let link = node.placed().expect("a link placed");
    assert_eq!(link.key, LinkKey::between(VHF, "N7LEM", "KZ2X-3"));
}

#[test]
fn a_found_neighbor_that_sorts_lower_is_not_called_and_joins_when_it_calls() {
    let mut node = Node::finding_on_vhf();
    let db0fhn = at("DB0FHN", VHF);
    node.hears_announcement(100, db0fhn);
    node.at(103);
    node.at(700);
    assert!(node.placed().is_none());

    let _link = node.exchanges_from(800, db0fhn);
    let known = [destination("DB0FHN", (Ssid::S0, Ssid::S15), 5, db0fhn)];
    assert_eq!(node.destinations(), known);
}

#[test]
fn a_found_neighbor_that_calls_before_we_do_is_answered_and_not_called() {
    let mut node = Node::finding_on_vhf();
    let n7lem = at("N7LEM", VHF);
    node.hears_announcement(100, n7lem);
    let link = node.answers_a_call_from(101, n7lem);
    node.at(103);
    assert_eq!(link.heard(), [OUR_HELLO]);
    assert!(node.placed().is_none());
}

#[test]
fn a_found_neighbor_is_kept_while_its_link_is_up_and_forgotten_1800_ticks_after() {
    let mut node = Node::finding_on_vhf();
    let db0fhn = at("DB0FHN", VHF);
    node.hears_announcement(100, db0fhn);
    let link = node.exchanges_from(200, db0fhn);
    node.hears(220, &link, b"3VK2DOT07123 \r");
    node.at(3000);
    assert!(node.has_neighbor(db0fhn));
    assert_eq!(node.resolves("VK2DOT-5"), Some(Reached::Through(db0fhn)));

    link.end.send_closed(Closed::Timeout);
    node.at(3001);
    assert_eq!(node.destinations(), []);
    node.at(4799);
    assert!(node.has_neighbor(db0fhn));
    node.at(4800);
    assert!(!node.has_neighbor(db0fhn));
    assert_eq!(node.resolves("DB0FHN"), None);
}

#[test]
fn a_found_neighbor_that_never_joins_is_forgotten_1800_ticks_after_its_last_announcement() {
    let mut node = Node::finding_on_vhf();
    let db0fhn = at("DB0FHN", VHF);
    node.hears_announcement(100, db0fhn);
    node.hears_announcement(1000, db0fhn);
    node.at(2799);
    assert!(node.has_neighbor(db0fhn));
    node.at(2800);
    assert!(!node.has_neighbor(db0fhn));

    assert_eq!(node.sent(VHF).len(), 1);
    node.hears_announcement(2900, db0fhn);
    assert_eq!(node.sent(VHF), [ANNOUNCEMENT], "it is found again");
    assert!(node.has_neighbor(db0fhn));
}

#[test]
fn a_link_that_is_being_placed_to_a_neighbor_that_is_forgotten_is_dropped() {
    let mut node = Node::finding_on_vhf();
    let n7lem = at("N7LEM", VHF);
    node.hears_announcement(100, n7lem);
    node.at(103);
    let first = node.placed().expect("a link placed");
    node.at(1500);
    assert!(first.was_dropped());
    node.hears_announcement(1600, n7lem);
    node.at(3300);
    let second = node.placed().expect("a link placed again");
    node.at(3399);
    assert!(!second.was_dropped());
    node.at(3400);
    assert!(second.was_dropped());
    assert!(!node.has_neighbor(n7lem));
}

#[test]
fn a_neighbor_that_is_configured_is_never_forgotten() {
    let w1aw = at("W1AW", VHF);
    let mut node = Node::finding(&[(w1aw, Role::Passive)], &[VHF]);
    node.at(0);
    node.hears_announcement(100, w1aw);
    node.at(10_000);
    assert!(node.has_neighbor(w1aw));
}

#[test]
fn an_announcement_from_this_node_or_from_a_neighbor_known_already_is_not_answered() {
    let (w1aw, db0fhn) = (at("W1AW", UHF), at("DB0FHN", VHF));
    let mut node = Node::finding(&[(w1aw, Role::Passive)], &[VHF, UHF]);
    node.at(0);
    node.hears_announcement(100, db0fhn);
    let _link = node.exchanges_from(200, db0fhn);
    let sent_so_far = [node.sent(VHF).len(), node.sent(UHF).len()];
    assert_eq!(sent_so_far, [2, 1]);

    let not_new =
        [at("KZ2X-5", VHF), w1aw, at("W1AW", VHF), at("DB0FHN", UHF), at("DB0FHN-7", VHF)];
    for sender in not_new {
        node.hears_announcement(300, sender);
        assert_eq!(node.sent(VHF), NOTHING, "{sender:?}");
        assert_eq!(node.sent(UHF), NOTHING, "{sender:?}");
    }
    let neighbors: Vec<Via<port::Num>> = node.flexnet.peers.keys().copied().collect();
    assert_eq!(neighbors, [db0fhn, w1aw]);
}

#[test]
fn a_node_with_20_neighbors_finds_no_other() {
    let configured: Vec<(Via<port::Num>, Role)> =
        ('A'..='T').map(|last| (at(&format!("DB0AA{last}"), UHF), Role::Passive)).collect();
    let n7lem = at("N7LEM", VHF);
    let mut full = Node::finding(&configured, &[VHF]);
    full.at(0);
    assert_eq!(full.sent(VHF), [ANNOUNCEMENT]);
    full.hears_announcement(100, n7lem);
    assert_eq!(full.sent(VHF), NOTHING);
    assert!(!full.has_neighbor(n7lem));

    let mut with_room = Node::finding(&configured[1..], &[VHF]);
    with_room.at(0);
    with_room.hears_announcement(100, n7lem);
    assert_eq!(with_room.sent(VHF), [ANNOUNCEMENT, ANNOUNCEMENT]);
    assert!(with_room.has_neighbor(n7lem));
}

#[test]
fn a_port_that_does_not_find_neighbors_announces_nothing_and_takes_no_announcement() {
    let mut node = Node::finding(&[], &[]);
    let n7lem = at("N7LEM", VHF);
    node.at(0);
    node.hears_announcement(100, n7lem);
    node.at(103);
    node.at(3100);
    assert_eq!(node.sent(VHF), NOTHING);
    assert!(!node.has_neighbor(n7lem));
    assert!(node.placed().is_none());
}

#[test]
fn a_node_told_to_quiesce_announces_nothing_and_takes_no_neighbor() {
    let mut node = Node::finding_on_vhf();
    let _quiet = node.handle.quiesce();
    let asked = node.flexnet.poll();
    node.step(50, asked);
    let n7lem = at("N7LEM", VHF);
    node.hears_announcement(100, n7lem);
    node.at(3000);
    assert_eq!(node.sent(VHF), NOTHING);
    assert!(!node.has_neighbor(n7lem));
}
