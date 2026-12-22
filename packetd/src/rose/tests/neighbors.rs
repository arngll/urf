// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use urf::wire::rose::{NeighborState as Reported, Role};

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
    let l = link_placed(&rose, &mgmt_rx).expect("a link placed");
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
fn a_neighbor_that_cannot_be_reached_is_out_of_order_until_the_period_has_passed() {
    let (mut rose, mgmt_rx) = with_routes_through(&[n0l()]);
    rose.begin();
    let l = link_placed(&rose, &mgmt_rx).expect("a link placed");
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
