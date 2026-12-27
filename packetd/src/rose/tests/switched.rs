// SPDX-License-Identifier: ISC

use urf::rose::wire::{Party, SwitchedCall as Reported, SwitchedSide as ReportedSide};

use super::super::{SwitchedCall, SwitchedSide, Via};
use super::*;
use crate::port;

fn side(neighbor: &Neighbor, on: u16, at: &str, user: &str) -> SwitchedSide {
    let station = Party { address: address(at), ax25: Some(id(user)) };
    SwitchedSide { via: neighbor.via, lci: lci(on), station }
}

fn n7lem_on_7(l: &Neighbor) -> SwitchedSide {
    side(l, 7, "2080123456", "N7LEM")
}

fn vk2dot_on_1(neighbor: &Neighbor) -> SwitchedSide {
    side(neighbor, 1, THERE, "VK2DOT")
}

fn call(calling: Option<SwitchedSide>, called: Option<SwitchedSide>) -> SwitchedCall {
    SwitchedCall { calling, called, since: SWITCHED_AT }
}

#[test]
fn a_switched_call_is_reported_from_its_request_through_its_acceptance_until_its_clear_is_confirmed()
 {
    let (mut rose, l, r) = switching();
    assert_eq!(rose.switched_calls(), []);

    switched_from_l_to_r(&mut rose, &l, &r);
    let both = call(Some(n7lem_on_7(&l)), Some(vk2dot_on_1(&r)));
    assert_eq!(rose.switched_calls(), [both]);

    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(rose.switched_calls(), [both]);

    l.sends(&mut rose, &on(lci(7), clear_request(Cause::DteOriginated)));
    assert_eq!(rose.switched_calls(), [both]);

    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(rose.switched_calls(), []);
}

#[test]
fn a_switched_call_whose_callers_link_goes_keeps_its_called_side_until_that_clear_is_confirmed() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    rose.link_lost(l.via);
    assert_eq!(rose.switched_calls(), [call(None, Some(vk2dot_on_1(&r)))]);
    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    assert_eq!(rose.switched_calls(), []);
}

#[test]
fn a_switched_call_whose_called_link_goes_keeps_its_calling_side_when_both_clears_cross() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::DteOriginated)));
    rose.link_lost(r.via);
    let calling_alone = call(Some(n7lem_on_7(&l)), None);
    assert_eq!(rose.switched_calls(), [calling_alone]);
    l.sends(&mut rose, &on(lci(7), clear_request(Cause::DteOriginated)));
    assert_eq!(rose.switched_calls(), [calling_alone]);
    l.sends(&mut rose, &on(lci(7), PacketBody::ClearConfirmation));
    assert_eq!(rose.switched_calls(), []);
}

#[test]
fn a_switched_call_cleared_here_on_both_sides_is_one_call_until_each_side_confirms() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "KE7XO"));
    assert_eq!(rose.switched_calls(), [call(Some(n7lem_on_7(&l)), Some(vk2dot_on_1(&r)))]);
    l.sends(&mut rose, &on(lci(7), PacketBody::ClearConfirmation));
    assert_eq!(rose.switched_calls(), [call(None, Some(vk2dot_on_1(&r)))]);
}

#[test]
fn a_switched_call_cleared_here_is_reported_until_t3_runs_out_when_neither_side_confirms() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    let cleared = rose.now;
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "KE7XO"));
    let both = call(Some(n7lem_on_7(&l)), Some(vk2dot_on_1(&r)));
    step_at(&mut rose, cleared + T3 - MOMENT);
    assert_eq!(rose.switched_calls(), [both]);
    step_at(&mut rose, cleared + T3);
    assert_eq!(rose.switched_calls(), []);
}

#[test]
fn a_switched_call_sent_on_to_the_next_alternative_is_the_same_call_with_its_new_neighbor() {
    let (mut rose, l, r, m) = switching_three();
    switched_from_l_to_r(&mut rose, &l, &r);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::OutOfOrder)));
    assert_eq!(rose.switched_calls(), [call(Some(n7lem_on_7(&l)), Some(vk2dot_on_1(&m)))]);
}

#[test]
fn switched_calls_are_in_the_order_they_were_switched_whatever_their_channels() {
    let (mut rose, l, _r) = switching();
    for (on, user) in [(9, "W1AW"), (3, "KE7XO")] {
        l.sends(&mut rose, &call_request(lci(on), "2080123456", user));
    }
    let callers: Vec<_> =
        rose.switched_calls().iter().map(|call| call.calling.map(|side| side.lci)).collect();
    assert_eq!(callers, [Some(lci(9)), Some(lci(3))]);
}

#[test]
fn a_call_refused_without_being_switched_and_a_call_placed_here_are_not_switched_calls() {
    let (mut rose, l, _r) = switching_through(&[]);
    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    assert_eq!(rose.switched_calls(), []);

    let (mut rose, _l, _r) = switching();
    let _placed = place_call(&mut rose);
    assert_eq!(rose.switched_calls(), []);
}

#[test]
fn a_running_rose_thread_answers_with_the_calls_it_switches() {
    let (neighbored, _session) = Neighbored::call_taken();
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    assert_eq!(runtime.block_on(neighbored.rose.switched()), Ok(vec![]));
}

#[test]
fn a_switched_call_is_reported_with_its_ports_by_name() {
    let (_, l, r) = switching();
    let vhf = "vhf".parse::<port::Name>().expect("a name");
    let named = |number: port::Num| (number == port::num(1)).then(|| vhf.clone());
    let reported = |neighbor: &str, on: u16, at: &str, user: &str| {
        let station = Party { address: address(at), ax25: Some(id(user)) };
        Some(ReportedSide { neighbor: id(neighbor), port: vhf.clone(), lci: lci(on), station })
    };
    let both = call(Some(n7lem_on_7(&l)), Some(vk2dot_on_1(&r)));
    assert_eq!(
        both.named(named),
        Some(Reported {
            calling: reported("N0L", 7, "2080123456", "N7LEM"),
            called: reported("N0R", 1, THERE, "VK2DOT"),
            since: SWITCHED_AT,
        })
    );
    let elsewhere = SwitchedSide { via: Via { port: port::num(2), ..r.via }, ..vk2dot_on_1(&r) };
    assert_eq!(call(None, Some(elsewhere)).named(named), None);
}
