// SPDX-License-Identifier: ISC

use super::*;

const HELLO_WITHOUT_FLAGS: &[u8] = b"0?%!\r";

impl Node {
    fn answering_n7lem_under(rules: Rules) -> (Self, Link) {
        let n7lem = at("N7LEM", VHF);
        let neighbor = FlexnetNeighbor { at: n7lem, role: Role::Passive, rules };
        let mut node = Self::waiting_for(vec![neighbor], |_, mac| mac);
        node.switch.start_ports();
        let link = node.answers_a_call_from(10, n7lem);
        node.at(11);
        assert_eq!(link.heard(), [OUR_HELLO]);
        (node, link)
    }
}

#[test]
fn a_relaxed_neighbor_joins_with_a_hello_without_flags_and_keeps_its_link_out_of_turn() {
    let n7lem = at("N7LEM", VHF);
    let (mut node, link) = Node::answering_n7lem_under(Rules::Relaxed);
    node.hears(15, &link, HELLO_WITHOUT_FLAGS);
    assert_eq!(link.heard(), [PROBE]);
    node.hears(20, &link, b"15\r");
    node.hears(30, &link, ENTRIES_WITH_A_PLUS);
    assert_eq!(link.heard(), [b"3-\r"]);
    assert!(!link.was_dropped());
    let known = [
        destination("N7LEM", (Ssid::S0, Ssid::S15), 5, n7lem),
        destination("VK2DOT", (Ssid::S0, Ssid::S7), 123, n7lem),
    ];
    assert_eq!(node.destinations(), known);
}

#[test]
fn any_other_neighbor_that_says_a_hello_without_flags_is_left() {
    let (mut node, link) = Node::answering_n7lem_under(Rules::Strict);
    node.hears(15, &link, HELLO_WITHOUT_FLAGS);
    assert_eq!(link.heard(), Vec::<Vec<u8>>::new());
    node.at(609);
    assert!(!link.end.leaving());
    node.at(610);
    assert!(link.end.leaving());
    assert_eq!(node.destinations(), []);
}

#[test]
fn the_switch_knows_which_configured_neighbors_are_relaxed_and_a_found_one_is_not() {
    let (vhf, uhf) = (at("N7LEM", VHF), at("DB0FHN", UHF));
    let neighbors = vec![
        FlexnetNeighbor { at: vhf, role: Role::Passive, rules: Rules::Relaxed },
        FlexnetNeighbor { at: uhf, role: Role::Passive, rules: Rules::Strict },
    ];
    let mut node = Node::waiting_for(neighbors, |_, mac| mac.finding_flexnet_neighbors());
    node.switch.start_ports();
    node.at(0);
    let found = at("W1AW", VHF);
    node.step(1, Picked::Tap(FromLink::Broadcast { via: found, info: Bytes::new() }));
    assert_eq!(node.flexnet.peers[&found].rules(), Rules::Strict);
    let relaxed = [vhf, uhf, found].map(|via| node.switch.is_relaxed_flexnet_neighbor(&via));
    assert_eq!(relaxed, [true, false, false]);
}
