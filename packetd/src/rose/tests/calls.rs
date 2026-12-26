// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use urf::rose::wire::CallState;

use super::*;
use crate::session::{Ask, Call, Reader, Request, RoseCall, Tuning};

const T1: Duration = Duration::from_secs(200);
const T2: Duration = Duration::from_secs(180);
const HOLD_BACK: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(600);
const SECOND: Duration = Duration::from_secs(1);

fn placed_with_an_idle_timeout() -> (super::super::Rose, Neighbor, Reader, crate::session::Writer) {
    let (mut rose, _l, r) = switching();
    rose.params.idle = Some(IDLE);
    let (reader, writer) = place_call(&mut rose);
    (rose, r, reader, writer)
}

fn in_state(state: CallState, timer: Option<Instant>, idle: Option<Instant>) -> Call {
    Call::Rose(RoseCall { state, timer, idle })
}

#[test]
fn a_call_is_awaiting_its_acceptance_until_t1_runs_out() {
    let (rose, _r, reader, _writer) = placed_with_an_idle_timeout();
    let awaiting = in_state(CallState::AwaitingCallAccepted, Some(rose.now + T1), None);
    assert_eq!(reader.figures().call, Some(awaiting));
}

#[test]
fn a_call_in_data_transfer_has_its_hold_back_and_its_idle_timeout_since_the_last_data() {
    let (mut rose, r, reader, _writer) = placed_with_an_idle_timeout();
    rose.now += SECOND;
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let quiet = in_state(CallState::DataTransfer, None, Some(rose.now + IDLE));
    assert_eq!(reader.figures().call, Some(quiet));

    rose.now += SECOND;
    r.sends(&mut rose, &on(lci(1), data_of(0, false, bytes::Bytes::from_static(b"one"))));
    let unacknowledged =
        in_state(CallState::DataTransfer, Some(rose.now + HOLD_BACK), Some(rose.now + IDLE));
    assert_eq!(reader.figures().call, Some(unacknowledged));
}

#[test]
fn a_call_being_reset_is_awaiting_its_confirmation_until_t2_runs_out() {
    let (mut rose, r, reader, _writer) = placed_with_an_idle_timeout();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    rose.now += SECOND;
    r.sends(&mut rose, &on(lci(1), data_of(3, false, bytes::Bytes::from_static(b"lost"))));
    let resetting = in_state(CallState::AwaitingResetConfirmation, Some(rose.now + T2), None);
    assert_eq!(reader.figures().call, Some(resetting));

    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    let quiet = in_state(CallState::DataTransfer, None, Some(rose.now + IDLE));
    assert_eq!(reader.figures().call, Some(quiet));
}

#[test]
fn a_call_whose_idle_timeout_changes_during_a_reset_is_not_idle_before_the_confirmation() {
    let (mut rose, r, reader, _writer) = placed_with_an_idle_timeout();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    r.sends(&mut rose, &on(lci(1), data_of(3, false, bytes::Bytes::from_static(b"lost"))));
    let resetting = in_state(CallState::AwaitingResetConfirmation, Some(rose.now + T2), None);
    let _ = r.heard();

    let minute = Duration::from_secs(60);
    let (tuning, _replied) = Tuning::new(Ask::Set(Setting::Idle(Some(minute))));
    let now = rose.now;
    rose.step(Picked::Session((r.via, lci(1)), Ok(Request::Rose(tuning))), now);
    assert_eq!(reader.figures().call, Some(resetting));

    rose.now += minute + SECOND;
    rose.fire_timers();
    assert_eq!(r.heard(), vec![]);
    assert_eq!(reader.figures().call, Some(resetting));

    r.sends(&mut rose, &on(lci(1), PacketBody::ResetConfirmation));
    let quiet = in_state(CallState::DataTransfer, None, Some(rose.now + minute));
    assert_eq!(reader.figures().call, Some(quiet));
}

#[test]
fn a_call_being_cleared_is_awaiting_its_confirmation_until_t3_runs_out() {
    let (mut rose, r, reader, writer) = placed_with_an_idle_timeout();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    rose.now += SECOND;
    writer.disconnect().unwrap();
    settle(&mut rose);
    let clearing = in_state(CallState::AwaitingClearConfirmation, Some(rose.now + T3), None);
    assert_eq!(reader.figures().call, Some(clearing));
}

#[test]
fn a_session_is_told_the_neighbor_and_channel_of_each_request_and_t1_starts_again_with_it() {
    let (mut rose, _l, r, m) = switching_three();
    let _other = place_call(&mut rose);
    let (mut reader, _writer) = place_call(&mut rose);
    assert_eq!(told(&mut reader), vec![requested_on(r.via, 2, 0x01A5), linked(r.via)]);
    let awaiting = in_state(CallState::AwaitingCallAccepted, Some(rose.now + T1), None);
    assert_eq!(reader.figures().call, Some(awaiting));

    rose.now += SECOND;
    r.sends(&mut rose, &on(lci(2), clear_request(Cause::OutOfOrder)));
    assert_eq!(told(&mut reader), vec![requested_on(m.via, 1, 0x01A5), linked(m.via)]);
    let awaiting = in_state(CallState::AwaitingCallAccepted, Some(rose.now + T1), None);
    assert_eq!(reader.figures().call, Some(awaiting));
}

#[test]
fn a_call_that_arrives_is_offered_with_its_channel() {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    let calls = answering(&rose, address_alone(HERE));
    r.sends(&mut rose, &Packet { lci: lci(9), ..call_without(None, Some("VK2DOT")) });
    let Some(crate::listener::Incoming::Rose { lci: on, held: _ringing, .. }) = calls.try_take()
    else {
        panic!("no call was offered");
    };
    assert_eq!(on, lci(9));
}

#[test]
fn a_call_that_arrives_is_offered_with_the_random_number_it_gives() {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    let calls = answering(&rose, address_alone(HERE));
    let facilities = Facilities {
        called: Party { address: address(HERE), call: None, digis: vec![] },
        calling: Party { address: address(THERE), call: Some(id("VK2DOT")), digis: vec![] },
        rand: Some(0x1234),
        failed: None,
    };
    let request = PacketBody::CallRequest {
        dest: address(HERE),
        src: address(THERE),
        facilities: facilities.encode().into(),
    };
    r.sends(&mut rose, &on(lci(9), request));
    let Some(crate::listener::Incoming::Rose { random_number, held: _ringing, .. }) =
        calls.try_take()
    else {
        panic!("no call was offered");
    };
    assert_eq!(random_number, Some(0x1234));
}

#[test]
fn a_call_that_arrives_without_a_random_number_is_offered_without_one() {
    let (mut rose, r, _mgmt_rx) = user_port_switch();
    let calls = answering(&rose, address_alone(HERE));
    r.sends(&mut rose, &call_without(None, Some("VK2DOT")));
    let Some(crate::listener::Incoming::Rose { random_number, held: _ringing, .. }) =
        calls.try_take()
    else {
        panic!("no call was offered");
    };
    assert_eq!(random_number, None);
}
