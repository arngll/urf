// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use urf::rose::wire::{NeighborState as Reported, Role};

use super::super::{NeighborState, Via};
use super::*;
use crate::port;

const T0: Duration = Duration::from_secs(180);
const NOT_ASKED: NeighborState = NeighborState {
    restarted: false,
    role: Role::Dte,
    restart_again_at: None,
    out_of_order_until: None,
    calls: 0,
};

fn with_calls(calls: usize) -> NeighborState {
    NeighborState { restarted: true, role: Role::Dce, calls, ..NOT_ASKED }
}

fn state_of(rose: &super::super::Rose, via: Via<port::Num>) -> Option<NeighborState> {
    rose.neighbor_states().get(&via).copied()
}

#[test]
fn a_neighbor_this_end_restarts_makes_it_the_dte_and_is_asked_again_until_it_confirms() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    assert_eq!(rose.neighbor_states(), [(n0l(), NOT_ASKED)].into());
    rose.begin();
    let l = link_placed(&mgmt_rx).expect("a link placed");
    assert_eq!(state_of(&rose, l.via), Some(NOT_ASKED));

    l.link.say(link_up());
    let start = rose.now;
    step_at(&mut rose, start);
    let asked = NeighborState { restart_again_at: Some(start + T0), ..NOT_ASKED };
    assert_eq!(state_of(&rose, l.via), Some(asked));
    step_at(&mut rose, start + T0);
    let asked_again = NeighborState { restart_again_at: Some(start + T0 * 2), ..NOT_ASKED };
    assert_eq!(state_of(&rose, l.via), Some(asked_again));

    l.sends(&mut rose, &restart_confirmation());
    assert_eq!(state_of(&rose, l.via), Some(NeighborState { restarted: true, ..NOT_ASKED }));
}

#[test]
fn a_neighbor_that_restarts_first_makes_this_end_the_dce() {
    let (mut rose, _switch) = rose_at(HERE);
    let r = Neighbor::linked(&mut rose, "N0R");
    assert_eq!(rose.neighbor_states(), [(r.via, with_calls(0))].into());
}

#[test]
fn a_neighbor_that_restarts_and_never_confirms_our_request_is_not_asked_again() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let l = link_placed(&mgmt_rx).expect("a link placed");
    l.link.say(link_up());
    let start = rose.now;
    step_at(&mut rose, start);
    assert_eq!(l.heard(), vec![restart_request()]);

    l.sends(&mut rose, &restart_request());
    assert_eq!(l.heard(), vec![restart_confirmation()]);
    assert_eq!(state_of(&rose, l.via), Some(with_calls(0)));

    step_at(&mut rose, start + T0);
    assert_eq!(l.heard(), vec![]);
    assert_eq!(state_of(&rose, l.via), Some(with_calls(0)));
    assert_eq!(rose.deadline(), None);
}

#[test]
fn a_neighbor_that_cannot_be_reached_is_out_of_order_until_the_period_has_passed() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let l = link_placed(&mgmt_rx).expect("a link placed");
    l.link.send_closed(crate::session::Closed::Timeout);
    let start = rose.now;
    step_at(&mut rose, start);
    let until = start + crate::config::OUT_OF_ORDER;
    let marked = NeighborState { out_of_order_until: Some(until), ..NOT_ASKED };
    assert_eq!(state_of(&rose, l.via), Some(marked));
    step_at(&mut rose, until - Duration::from_millis(1));
    assert_eq!(state_of(&rose, l.via), Some(marked));
    step_at(&mut rose, until);
    assert_eq!(state_of(&rose, l.via), Some(NOT_ASKED));
}

fn hears_link_up(rose: &mut super::super::Rose, via: Via<port::Num>, at: Instant) {
    let up = crate::switch::FromLink::Up(link_to(via), crate::switch::CameUp::Answered);
    assert!(rose.step(Picked::Tap(up), at));
}

#[test]
fn a_link_to_a_neighbor_that_another_placed_ends_its_out_of_order_mark_when_it_comes_up() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l(), named("N0R")]);
    rose.begin();
    let l = link_placed(&mgmt_rx).expect("a link placed");
    l.link.send_closed(crate::session::Closed::Timeout);
    let start = rose.now;
    step_at(&mut rose, start);
    let until = start + crate::config::OUT_OF_ORDER;
    let marked = NeighborState { out_of_order_until: Some(until), ..NOT_ASKED };

    hears_link_up(&mut rose, named("N0R"), start + Duration::from_secs(1));
    assert_eq!(state_of(&rose, n0l()), Some(marked));
    hears_link_up(&mut rose, n0l(), start + Duration::from_secs(2));
    assert_eq!(state_of(&rose, n0l()), Some(NOT_ASKED));
}

#[test]
fn a_neighbor_whose_link_comes_up_before_rose_reads_that_its_own_failed_is_not_out_of_order() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let l = link_placed(&mgmt_rx).expect("a link placed");
    l.link.send_closed(crate::session::Closed::Timeout);
    let now = rose.now;
    hears_link_up(&mut rose, n0l(), now);
    assert_eq!(state_of(&rose, n0l()), Some(NOT_ASKED));
}

#[test]
fn a_neighbor_with_neither_a_route_nor_a_link_has_no_state() {
    let (mut rose, l, r) = switching();
    rose.routes = protocol::rose::route::Routes::default();
    rose.link_lost(l.via);
    assert_eq!(rose.neighbor_states(), [(r.via, with_calls(0))].into());
}

#[test]
fn a_neighbors_calls_are_those_placed_switched_and_being_cleared_through_it() {
    let (mut rose, l, r) = switching();
    let _placed = place_call(&mut rose);
    assert_eq!(state_of(&rose, r.via), Some(with_calls(1)));

    l.sends(&mut rose, &call_request(lci(7), "2080123456", "N7LEM"));
    assert_eq!(state_of(&rose, l.via), Some(with_calls(1)));
    assert_eq!(state_of(&rose, r.via), Some(with_calls(2)));

    rose.link_lost(l.via);
    assert_eq!(state_of(&rose, l.via), Some(NOT_ASKED));
    assert_eq!(state_of(&rose, r.via), Some(with_calls(2)), "the switched call is being cleared");
    r.sends(&mut rose, &on(lci(2), PacketBody::ClearConfirmation));
    assert_eq!(state_of(&rose, r.via), Some(with_calls(1)));
}

#[test]
fn a_call_put_through_to_a_user_is_one_of_its_neighbors() {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    r.sends(&mut rose, &call_for_a_user(THERE, HERE));
    settle(&mut rose);
    assert_eq!(state_of(&rose, r.via), Some(with_calls(1)));
}

#[test]
fn a_running_thread_answers_with_the_state_of_each_neighbor() {
    let (neighbored, _session) = Neighbored::call_taken();
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    let states = runtime.block_on(neighbored.rose.neighbors());
    assert_eq!(states, Ok([(neighbored.vk2dot.via, with_calls(1))].into()));
    neighbored.stop();
}

#[test]
fn a_neighbors_deadlines_are_reported_as_the_time_left() {
    let now = Instant::now();
    let state = NeighborState {
        restart_again_at: Some(now + Duration::from_millis(179_500)),
        out_of_order_until: Some(now + Duration::from_secs(60)),
        calls: 3,
        ..NOT_ASKED
    };
    let reported = Reported {
        restarted: false,
        role: Role::Dte,
        restart_again_in: Some(Duration::from_millis(179_500)),
        out_of_order_for: Some(Duration::from_secs(60)),
        calls: 3,
    };
    assert_eq!(state.at(now), reported);
    let late = Reported {
        restart_again_in: Some(Duration::ZERO),
        out_of_order_for: Some(Duration::ZERO),
        ..reported
    };
    assert_eq!(state.at(now + Duration::from_secs(200)), late);
}

fn tapped_at(
    local: &str,
    remote: &Neighbor,
    session: Option<crate::session::Session>,
) -> crate::switch::Tapped {
    let tapped = remote.tapped(session, &restart_request());
    let key = crate::switch::LinkKey { local: id(local), ..tapped.key };
    crate::switch::Tapped { key, ..tapped }
}

#[test]
fn rose_takes_no_link_at_an_address_other_than_its_nodes() {
    let (mut rose, _switch) = rose_at(HERE);
    let (vk2dot, session) = Neighbor::new("VK2DOT");
    rose.on_tapped(tapped_at("NJ7P-4", &vk2dot, Some(session)));
    assert!(vk2dot.link.gone());
    assert_eq!(vk2dot.heard(), vec![]);
    assert_eq!(state_of(&rose, vk2dot.via), None);
}

#[test]
fn a_restart_request_on_a_link_at_another_address_leaves_the_calls_with_the_neighbor_up() {
    let (mut rose, _l, r) = switching();
    let _call = place_call(&mut rose);
    assert_eq!(state_of(&rose, r.via), Some(with_calls(1)));
    let before = r.heard().len();
    let (at_the_port, session) = Neighbor::new("N0R");
    rose.on_tapped(tapped_at("NJ7P-4", &at_the_port, Some(session)));
    rose.on_tapped(tapped_at("NJ7P-4", &at_the_port, None));
    assert_eq!((before, r.heard()), (1, vec![]));
    assert_eq!(state_of(&rose, r.via), Some(with_calls(1)));
}

const TAKEN_BY_THE_LINK: usize = 8;
const KEPT_FOR_A_LINK: usize = 1024;

fn given_up(rose: &super::super::Rose) -> NeighborState {
    let until = rose.now + crate::config::OUT_OF_ORDER;
    NeighborState { out_of_order_until: Some(until), ..NOT_ASKED }
}

#[test]
fn a_neighbor_that_takes_none_of_the_diagnostics_it_causes_is_out_of_order_once_1025_wait() {
    let (mut rose, l, r) = switching();
    accepted_from_l_to_r(&mut rose, &l, &r);
    let now = rose.now;
    for _ in 0..TAKEN_BY_THE_LINK + KEPT_FOR_A_LINK {
        r.sends_octets(&mut rose, &[0x30, 0x05, 0x0B]);
    }
    step_at(&mut rose, now);
    assert!(!r.link.gone());
    assert_eq!(state_of(&rose, r.via), Some(with_calls(1)));
    assert_eq!(l.heard(), vec![]);

    r.sends_octets(&mut rose, &[0x30, 0x05, 0x0B]);
    step_at(&mut rose, now);
    assert!(r.link.gone());
    assert_eq!(state_of(&rose, r.via), Some(given_up(&rose)));
    assert_eq!(l.heard(), vec![cleared_here(lci(7), Cause::OutOfOrder, 0, &here())]);
}

#[test]
fn what_waits_for_a_neighbors_link_to_come_up_and_restart_is_held_to_the_same_limit() {
    let (mut rose, mgmt_rx) = with_routes_through(&[]);
    let l = Neighbor::linked(&mut rose, "N0L");
    rose.routes.add(address(THERE).prefix(10), named("N0R"));
    let call_on =
        |channel: u16| call_request(lci(channel), &format!("208012{channel:04}"), "N7LEM");
    l.sends(&mut rose, &call_on(1));
    let r = link_placed(&mgmt_rx).expect("a link placed for the call");
    let now = rose.now;
    let calls_beside_the_restart = 1023;
    for channel in 2..=calls_beside_the_restart {
        l.sends(&mut rose, &call_on(channel));
    }
    step_at(&mut rose, now);
    assert!(!r.link.gone());
    assert_eq!(l.heard(), vec![]);

    l.sends(&mut rose, &call_on(calls_beside_the_restart + 1));
    step_at(&mut rose, now);
    assert!(r.link.gone());
    assert_eq!(state_of(&rose, r.via), Some(given_up(&rose)));
    let heard = l.heard();
    assert_eq!(heard.len(), TAKEN_BY_THE_LINK);
    for clear in heard {
        assert_eq!(clear, cleared_here(clear.lci, Cause::OutOfOrder, 0, &here()));
    }
}
