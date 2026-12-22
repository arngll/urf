// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use urf::wire::rose::CallState;

use super::*;
use crate::session::{Reader, RoseCall};

const T1: Duration = Duration::from_secs(200);
const T2: Duration = Duration::from_secs(180);
const T3: Duration = Duration::from_secs(180);
const HOLD_BACK: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(600);
const SECOND: Duration = Duration::from_secs(1);

fn placed_with_an_idle_timeout() -> (super::super::Rose, Neighbor, Reader, crate::session::Writer) {
    let (mut rose, _l, r) = switching();
    rose.params.idle = Some(IDLE);
    let (reader, writer) = place_call(&mut rose);
    (rose, r, reader, writer)
}

fn in_state(state: CallState, timer: Option<Instant>, idle: Option<Instant>) -> RoseCall {
    RoseCall { state, timer, idle }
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
fn a_call_being_cleared_is_awaiting_its_confirmation_until_t3_runs_out() {
    let (mut rose, r, reader, writer) = placed_with_an_idle_timeout();
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    rose.now += SECOND;
    writer.abort(None);
    settle(&mut rose);
    let clearing = in_state(CallState::AwaitingClearConfirmation, Some(rose.now + T3), None);
    assert_eq!(reader.figures().call, Some(clearing));
}
