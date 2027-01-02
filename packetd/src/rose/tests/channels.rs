// SPDX-License-Identifier: ISC

use super::*;

fn asked_to_restart(rose: &mut super::super::Rose, call: &str) -> Neighbor {
    let (neighbor, session) = Neighbor::new(call);
    let before_the_restart = on(lci(9), clear_request(Cause::DteOriginated));
    rose.on_tapped(neighbor.tapped(Some(session), &before_the_restart));
    assert_eq!(neighbor.heard(), vec![restart_request()]);
    neighbor
}

fn linked_as_the_dte(rose: &mut super::super::Rose, call: &str) -> Neighbor {
    let neighbor = asked_to_restart(rose, call);
    neighbor.sends(rose, &restart_confirmation());
    assert_eq!(neighbor.heard(), vec![]);
    neighbor
}

fn restarted_with_ours_unconfirmed(rose: &mut super::super::Rose, call: &str) -> Neighbor {
    let neighbor = asked_to_restart(rose, call);
    neighbor.sends(rose, &restart_request());
    assert_eq!(neighbor.heard(), vec![restart_confirmation()]);
    neighbor
}

fn linked_with_restarts_crossed(rose: &mut super::super::Rose, call: &str) -> Neighbor {
    let neighbor = restarted_with_ours_unconfirmed(rose, call);
    neighbor.sends(rose, &restart_confirmation());
    assert_eq!(neighbor.heard(), vec![]);
    neighbor
}

fn with_dce_when_restarts_cross(call: &str) -> super::super::Rose {
    let (switch, _mgmt_rx) = switch_on_port_1();
    let neighbor = crate::port::Neighbor {
        via: urf::ax25::wire::Path::DIRECT,
        mode: None,
        max_calls: None,
        options: NeighborOptions { dce_when_restarts_cross: true, ..NeighborOptions::default() },
    };
    let mac = switch.mac(crate::port::num(1)).expect("port 1");
    mac.neighbors_are(std::collections::BTreeMap::from([(id(call), neighbor)]));
    let (setup, _, _) = setup_at(HERE);
    let setup = super::super::Setup { switch, ..setup };
    let (_handle, rose) = super::super::build(setup, Instant::now());
    rose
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

fn first_channel_to(rose: &mut super::super::Rose, neighbor: &Neighbor) -> Vec<Lci> {
    route_through(rose, neighbor);
    let _call = place_call(rose);
    channels_heard(neighbor)
}

#[test]
fn after_restarts_that_cross_the_end_of_lower_address_calls_on_the_top_channel() {
    let (mut rose, _switch) = rose_at(HERE);
    let w = linked_with_restarts_crossed(&mut rose, "W1XYZ");
    assert_eq!(first_channel_to(&mut rose, &w), vec![lci(4095)]);
}

#[test]
fn after_restarts_that_cross_the_end_of_higher_address_calls_on_channel_1() {
    let (mut rose, _switch) = rose_at(HERE);
    let r = linked_with_restarts_crossed(&mut rose, "N0R");
    assert_eq!(first_channel_to(&mut rose, &r), vec![lci(1)]);
}

#[test]
fn after_restarts_that_cross_a_neighbor_with_dce_when_restarts_cross_is_called_on_the_top_channel()
{
    let mut rose = with_dce_when_restarts_cross("N0R");
    let r = linked_with_restarts_crossed(&mut rose, "N0R");
    assert_eq!(first_channel_to(&mut rose, &r), vec![lci(4095)]);
}

#[test]
fn a_neighbor_of_higher_address_that_restarts_and_never_confirms_ours_is_called_on_channel_1() {
    let (mut rose, _switch) = rose_at(HERE);
    let w = restarted_with_ours_unconfirmed(&mut rose, "W1XYZ");
    assert_eq!(first_channel_to(&mut rose, &w), vec![lci(1)]);
}

#[test]
fn a_neighbor_of_lower_address_that_restarts_and_never_confirms_ours_is_called_on_channel_1() {
    let (mut rose, _switch) = rose_at(HERE);
    let r = restarted_with_ours_unconfirmed(&mut rose, "N0R");
    assert_eq!(first_channel_to(&mut rose, &r), vec![lci(1)]);
}

#[test]
fn a_neighbor_with_dce_when_restarts_cross_that_never_confirms_ours_is_called_on_channel_1() {
    let mut rose = with_dce_when_restarts_cross("N0R");
    let r = restarted_with_ours_unconfirmed(&mut rose, "N0R");
    assert_eq!(first_channel_to(&mut rose, &r), vec![lci(1)]);
}

#[test]
fn a_neighbor_with_dce_when_restarts_cross_that_alone_asks_for_the_restart_is_called_on_channel_1()
{
    let mut rose = with_dce_when_restarts_cross("N0R");
    let r = Neighbor::linked(&mut rose, "N0R");
    assert_eq!(first_channel_to(&mut rose, &r), vec![lci(1)]);
}

fn called_on(
    rose: &mut super::super::Rose,
    neighbor: &Neighbor,
    channel: Lci,
) -> (Packet, crate::session::Reader) {
    let (reader, _writer) = place_call(rose);
    let [call] = &neighbor.heard()[..] else {
        panic!("one CALL REQUEST");
    };
    assert_eq!(call.lci, channel);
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
fn a_call_that_collides_where_this_node_is_the_dte_keeps_its_channel_though_its_address_is_higher()
{
    let (mut rose, _switch) = rose_at(HERE);
    let r = linked_as_the_dte(&mut rose, "N0R");
    let l = Neighbor::linked(&mut rose, "N0L");
    route_through(&mut rose, &r);
    route_through(&mut rose, &l);
    let (_ours, mut reader) = called_on(&mut rose, &r, lci(4095));
    r.sends(&mut rose, &call_request(lci(4095), "2080123456", "N7LEM"));
    assert_eq!(r.heard(), vec![]);
    assert_eq!(l.heard(), vec![]);

    r.sends(&mut rose, &on(lci(4095), PacketBody::CallAccepted));
    assert_eq!(connected_on(&mut reader), lci(4095));
}

#[test]
fn a_call_that_collides_where_this_node_is_the_dce_moves_though_its_address_is_lower() {
    let (mut rose, _switch) = rose_at(HERE);
    let w = Neighbor::linked(&mut rose, "W1XYZ");
    let l = Neighbor::linked(&mut rose, "N0L");
    route_through(&mut rose, &w);
    route_through(&mut rose, &l);
    let (ours, mut reader) = called_on(&mut rose, &w, lci(1));
    let theirs = call_request(lci(1), "2080123456", "N7LEM");
    w.sends(&mut rose, &theirs);
    assert_eq!(w.heard(), vec![switched(&ours, lci(2))]);
    assert_eq!(l.heard(), vec![switched(&theirs, lci(1))]);

    w.sends(&mut rose, &on(lci(2), PacketBody::CallAccepted));
    assert_eq!(connected_on(&mut reader), lci(2));
}

#[test]
fn a_call_that_must_move_and_has_no_other_channel_ends_and_the_neighbors_is_taken() {
    use crate::session::{Closed, Received};
    let (mut rose, l, r) = switching_one_call_at_a_time();
    rose.routes.add(address("2080123456").prefix(10), l.via);
    let (_ours, mut reader) = called_on(&mut rose, &r, lci(1));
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

fn starts_over(rose: &mut super::super::Rose, neighbor: Neighbor) -> Neighbor {
    use crate::switch::{FromLink, LinkKey, StartedOver};
    let (again, session) = Neighbor::new(&neighbor.via.id.to_string());
    again.link.say(link_up());
    let key = LinkKey { local: rose.node, ..link_to(neighbor.via) };
    let started_over = StartedOver { key, ended: neighbor.link, session };
    let now = rose.now;
    assert!(rose.step(Picked::Tap(FromLink::StartedOver(started_over)), now));
    again
}

#[test]
fn a_link_that_starts_over_clears_its_calls_and_takes_its_role_from_the_restart_that_follows() {
    use crate::session::{Closed, Received};
    let (mut rose, _switch) = rose_at(HERE);
    let l = Neighbor::linked(&mut rose, "N0L");
    let r = Neighbor::linked(&mut rose, "N0R");
    route_through(&mut rose, &r);
    accepted_from_l_to_r(&mut rose, &l, &r);
    let (_ours, mut reader) = called_on(&mut rose, &r, lci(2));
    r.sends(&mut rose, &on(lci(2), PacketBody::CallAccepted));
    assert_eq!(connected_on(&mut reader), lci(2));

    let r = starts_over(&mut rose, r);
    assert_eq!(told(&mut reader), vec![Received::Closed(Closed::LinkFailure)]);
    assert_eq!(l.heard(), vec![refused_here(lci(7), Cause::OutOfOrder, &here())]);
    assert_eq!(r.heard(), vec![restart_request()]);

    r.sends(&mut rose, &restart_confirmation());
    assert_eq!(first_channel_to(&mut rose, &r), vec![lci(4095)]);
}

#[test]
fn a_confirmation_after_the_link_starts_over_does_not_make_the_restarts_before_it_cross() {
    let (mut rose, _switch) = rose_at(HERE);
    let r = restarted_with_ours_unconfirmed(&mut rose, "N0R");
    let r = starts_over(&mut rose, r);
    assert_eq!(r.heard(), vec![restart_request()]);
    r.sends(&mut rose, &restart_confirmation());
    assert_eq!(first_channel_to(&mut rose, &r), vec![lci(4095)]);
}

#[test]
fn a_call_not_yet_accepted_goes_to_the_next_neighbor_when_its_link_starts_over() {
    let (mut rose, l, r) = switching();
    let (_ours, mut reader) = called_on(&mut rose, &r, lci(1));
    let r = starts_over(&mut rose, r);
    assert_eq!(r.heard(), vec![restart_request()]);
    assert_eq!(channels_heard(&l), vec![lci(1)]);
    l.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(connected_on(&mut reader), lci(1));
}

#[test]
fn what_rose_wrote_before_it_read_that_the_link_started_over_is_lost_with_the_call() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    l.sends(&mut rose, &on(lci(7), data(0, 0, b"late")));
    let now = rose.now;
    step_at(&mut rose, now);
    let _ = l.heard();

    let r = starts_over(&mut rose, r);
    assert_eq!(r.heard(), vec![restart_request()]);
    assert_eq!(l.heard(), vec![refused_here(lci(7), Cause::OutOfOrder, &here())]);
    r.sends(&mut rose, &restart_confirmation());
    assert_eq!(r.heard(), vec![]);
}

#[test]
fn what_waits_for_the_restart_is_dropped_when_the_link_starts_over() {
    let (mut rose, _switch) = rose_at(HERE);
    let r = asked_to_restart(&mut rose, "N0R");
    route_through(&mut rose, &r);
    let (mut reader, _writer) = place_call(&mut rose);
    assert_eq!(r.heard(), vec![], "the CALL REQUEST waits");

    let r = starts_over(&mut rose, r);
    assert_eq!(r.heard(), vec![restart_request()]);
    r.sends(&mut rose, &restart_confirmation());
    assert_eq!(r.heard(), vec![]);
    let closed = crate::session::Received::Closed(crate::session::Closed::LinkFailure);
    assert_eq!(told(&mut reader).last(), Some(&closed));
}

struct End {
    rose: super::super::Rose,
    far: Neighbor,
}

impl End {
    fn of_a_link(node: &str, to: &str) -> Self {
        let (setup, _switch, _tap) = setup_at(HERE);
        let node = id(node);
        let (_handle, mut rose) =
            super::super::build(super::super::Setup { node, ..setup }, Instant::now());
        let (far, session) = Neighbor::new(to);
        far.link.say(link_up());
        rose.links.adopt(crate::switch::LinkKey { local: node, ..link_to(far.via) }, session);
        let now = rose.now;
        step_at(&mut rose, now);
        Self { rose, far }
    }

    fn starts_over(self) -> Self {
        let Self { mut rose, far } = self;
        let far = starts_over(&mut rose, far);
        Self { rose, far }
    }

    fn hears(&mut self, packets: &[Packet]) {
        for packet in packets {
            let key = crate::switch::LinkKey { local: self.rose.node, ..link_to(self.far.via) };
            let data = packet.encode().into();
            self.rose.on_tapped(crate::switch::Tapped { key, data, session: None });
        }
    }

    fn says(&self) -> Vec<Packet> {
        self.far.heard()
    }

    fn calls_on(&mut self) -> Vec<Lci> {
        first_channel_to(&mut self.rose, &self.far)
    }
}

#[test]
fn ends_whose_restarts_cross_on_a_link_that_then_starts_over_number_from_opposite_ends() {
    let mut l = End::of_a_link("N0L", "N0R");
    let r = End::of_a_link("N0R", "N0L");
    assert_eq!((l.says(), r.says()), (vec![restart_request()], vec![restart_request()]));
    l.hears(&[restart_request()]);
    assert_eq!(l.says(), vec![restart_confirmation()]);

    let (mut l, mut r) = (l.starts_over(), r.starts_over());
    assert_eq!((l.says(), r.says()), (vec![restart_request()], vec![restart_request()]));
    l.hears(&[restart_request()]);
    r.hears(&[restart_request()]);
    assert_eq!((l.says(), r.says()), (vec![restart_confirmation()], vec![restart_confirmation()]));
    l.hears(&[restart_confirmation()]);
    r.hears(&[restart_confirmation()]);
    assert_eq!((l.says(), r.says()), (vec![], vec![]));
    assert_eq!((l.calls_on(), r.calls_on()), (vec![lci(4095)], vec![lci(1)]));
}
