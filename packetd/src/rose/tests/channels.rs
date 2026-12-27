// SPDX-License-Identifier: ISC

use super::*;

fn linked_as_the_dte(rose: &mut super::super::Rose, call: &str) -> Neighbor {
    let (neighbor, session) = Neighbor::new(call);
    rose.on_tapped(neighbor.tapped(Some(session), &restart_confirmation()));
    assert_eq!(neighbor.heard(), vec![]);
    neighbor
}

fn with_n0l_limited_to_254() -> (super::super::Rose, Neighbor, Neighbor) {
    let (switch, _mgmt_rx) = switch_on_port_1();
    one_neighbor_is_limited(&switch, "N0L", 254);
    let (setup, _, _) = setup_at(HERE);
    let setup = super::super::Setup { switch, ..setup };
    let (_handle, mut rose) = super::super::build(setup, Instant::now());
    let l = linked_as_the_dte(&mut rose, "N0L");
    let r = linked_as_the_dte(&mut rose, "N0R");
    (rose, l, r)
}

fn route_through(rose: &mut super::super::Rose, neighbor: &Neighbor) {
    rose.routes.add(address(THERE).prefix(10), neighbor.via);
}

fn channels_heard(neighbor: &Neighbor) -> Vec<Lci> {
    neighbor.heard().iter().map(|packet| packet.lci).collect()
}

#[test]
fn a_call_placed_to_a_neighbor_with_a_limit_takes_the_limits_top_channel() {
    let (mut rose, l, _r) = with_n0l_limited_to_254();
    route_through(&mut rose, &l);
    let _call = place_call(&mut rose);
    assert_eq!(channels_heard(&l), vec![lci(254)]);
}

#[test]
fn a_call_placed_to_a_neighbor_without_a_limit_takes_channel_4095() {
    let (mut rose, _l, r) = with_n0l_limited_to_254();
    route_through(&mut rose, &r);
    let _call = place_call(&mut rose);
    assert_eq!(channels_heard(&r), vec![lci(4095)]);
}

#[test]
fn a_call_switched_to_a_neighbor_with_a_limit_takes_the_limits_top_channel() {
    let (mut rose, l, r) = with_n0l_limited_to_254();
    route_through(&mut rose, &l);
    let call = call_request(lci(7), "2080123456", "N7LEM");
    r.sends(&mut rose, &call);
    assert_eq!(l.heard(), vec![switched(&call, lci(254))]);
}

#[test]
fn a_neighbors_new_limit_applies_to_the_next_call_on_a_link_already_up() {
    let (mut rose, l, _r) = with_n0l_limited_to_254();
    route_through(&mut rose, &l);
    let _first = place_call(&mut rose);
    one_neighbor_is_limited(&rose.switch, "N0L", 100);
    let _second = place_call(&mut rose);
    assert_eq!(channels_heard(&l), vec![lci(254), lci(100)]);
}

#[test]
fn a_call_from_a_neighbor_on_a_channel_above_its_limit_is_answered_with_diagnostic_36() {
    let (mut rose, l, r) = with_n0l_limited_to_254();
    route_through(&mut rose, &r);
    l.sends(&mut rose, &call_request(lci(255), "2080123456", "N7LEM"));
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x00, 0xF1, 0x24, 0x10, 0xFF, 0x0B]]);
    assert_eq!(r.heard(), vec![]);
}

#[test]
fn a_packet_with_no_type_on_a_channel_above_a_neighbors_limit_is_answered_with_diagnostic_36() {
    let (mut rose, l, _r) = with_n0l_limited_to_254();
    l.sends_octets(&mut rose, &[0x10, 0xFF]);
    assert_eq!(l.heard_octets(), vec![vec![0x10, 0x00, 0xF1, 0x24, 0x10, 0xFF]]);
}

#[test]
fn a_call_from_a_neighbor_on_its_limits_top_channel_is_switched() {
    let (mut rose, l, r) = with_n0l_limited_to_254();
    route_through(&mut rose, &r);
    let call = call_request(lci(254), "2080123456", "N7LEM");
    l.sends(&mut rose, &call);
    assert_eq!(r.heard(), vec![switched(&call, lci(4095))]);
    assert_eq!(l.heard(), vec![]);
}

#[test]
fn a_call_up_when_its_neighbors_limit_is_lowered_keeps_its_channel() {
    let (mut rose, l, _r) = with_n0l_limited_to_254();
    route_through(&mut rose, &l);
    let _call = place_call(&mut rose);
    assert_eq!(channels_heard(&l), vec![lci(254)]);
    one_neighbor_is_limited(&rose.switch, "N0L", 100);
    l.sends(&mut rose, &on(lci(254), PacketBody::CallAccepted));
    assert_eq!(l.heard(), vec![]);
    let state = rose.calls[&(l.via, lci(254))].call.state();
    assert_eq!(state, protocol::rose::state::State::DataTransfer);
}

fn called_on(
    rose: &mut super::super::Rose,
    neighbor: &Neighbor,
) -> (Packet, crate::session::Reader) {
    let (reader, _writer) = place_call(rose);
    let [call] = &neighbor.heard()[..] else {
        panic!("one CALL REQUEST");
    };
    assert_eq!(call.lci, lci(1));
    (call.clone(), reader)
}

fn connected_on(reader: &mut crate::session::Reader) -> Lci {
    use crate::session::{Established, Received};
    match told(reader).last() {
        Some(Received::Connected(Established::Rose { lci, .. })) => *lci,
        other => panic!("connected, not {other:?}"),
    }
}

#[test]
fn a_call_that_collides_with_one_from_a_neighbor_of_lower_address_moves_to_another_channel() {
    let (mut rose, l, r) = switching();
    let (ours, mut reader) = called_on(&mut rose, &r);
    let theirs = call_request(lci(1), "2080123456", "N7LEM");
    r.sends(&mut rose, &theirs);
    assert_eq!(r.heard(), vec![switched(&ours, lci(2))]);
    assert_eq!(l.heard(), vec![switched(&theirs, lci(1))]);

    r.sends(&mut rose, &on(lci(2), PacketBody::CallAccepted));
    assert_eq!(connected_on(&mut reader), lci(2));
}

#[test]
fn a_call_that_collides_with_one_from_a_neighbor_of_higher_address_keeps_its_channel() {
    let (mut rose, _switch) = rose_at(HERE);
    let w = Neighbor::linked(&mut rose, "W1XYZ");
    let l = Neighbor::linked(&mut rose, "N0L");
    rose.routes.add(address(THERE).prefix(10), w.via);
    rose.routes.add(address(THERE).prefix(10), l.via);
    let (_ours, mut reader) = called_on(&mut rose, &w);
    w.sends(&mut rose, &call_request(lci(1), "2080123456", "N7LEM"));
    assert_eq!(w.heard(), vec![]);
    assert_eq!(l.heard(), vec![]);

    w.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(connected_on(&mut reader), lci(1));
}

#[test]
fn a_call_that_must_move_and_has_no_other_channel_ends_and_the_neighbors_is_taken() {
    use crate::session::{Closed, Received};
    let (mut rose, l, r) = switching_one_call_at_a_time();
    rose.routes.add(address("2080123456").prefix(10), l.via);
    let (_ours, mut reader) = called_on(&mut rose, &r);
    let PacketBody::CallRequest { facilities, .. } = call_request(lci(1), THERE, "VK2DOT").body
    else {
        panic!("a CALL REQUEST");
    };
    let theirs =
        PacketBody::CallRequest { dest: address("2080123456"), src: address(THERE), facilities };
    r.sends(&mut rose, &on(lci(1), theirs.clone()));
    assert_eq!(told(&mut reader).last(), Some(&Received::Closed(Closed::Busy)));
    assert_eq!(r.heard(), vec![]);
    assert_eq!(l.heard(), vec![on(lci(1), theirs)]);
}
