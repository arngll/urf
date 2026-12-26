// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf_protocol::ax25::Pid;
use urf_protocol::seq::{Mod8, Seq};

use super::super::Rose;
use super::*;
use crate::session::{Closed, Reader, Received, Writer};

const GOODBYE_WAIT: Duration = Duration::from_secs(180);
const HOLD_BACK: Duration = Duration::from_secs(5);
const T3: Duration = Duration::from_secs(180);
const SECOND: Duration = Duration::from_secs(1);

fn hangs_up_after(rose: &mut Rose, writer: &Writer, pieces: &[&'static [u8]]) -> Instant {
    for piece in pieces {
        writer.try_send(Pid::NoLayer3, Bytes::from_static(piece)).expect("room for the piece");
    }
    writer.disconnect().expect("the call is served");
    settle(rose);
    rose.now
}

fn hung_up_after(pieces: &[&'static [u8]]) -> (Rose, Neighbor, Reader, Writer, Instant) {
    let (mut rose, _l, r) = switching();
    let (mut reader, writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let hung_up = hangs_up_after(&mut rose, &writer, pieces);
    let _ = (r.heard(), told(&mut reader));
    (rose, r, reader, writer, hung_up)
}

fn acknowledged_to(nr: u8) -> Seq<Mod8> {
    Seq::new(nr, Mod8).expect("a number")
}

fn is_cleared_at(rose: &mut Rose, neighbor: &Neighbor, at: Instant) {
    step_at(rose, at - SECOND);
    assert_eq!(neighbor.heard(), vec![]);
    step_at(rose, at);
    assert_eq!(neighbor.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
}

#[test]
fn a_goodbye_the_far_end_says_nothing_to_clears_the_call_at_180_seconds_and_it_timed_out() {
    let (mut rose, r, mut reader, _writer, hung_up) = hung_up_after(&[b"73"]);
    is_cleared_at(&mut rose, &r, hung_up + GOODBYE_WAIT);

    r.sends(&mut rose, &on(lci(1), PacketBody::ClearConfirmation));
    rose.tend();
    assert_eq!(told(&mut reader), vec![Received::Closed(Closed::Timeout)]);
}

#[test]
fn a_goodbye_to_a_far_end_that_stays_rnr_clears_the_call_at_180_seconds() {
    let (mut rose, r, _reader, _writer, hung_up) = hung_up_after(&[b"73"]);
    for seconds in [60, 120, 170] {
        step_at(&mut rose, hung_up + Duration::from_secs(seconds));
        r.sends(&mut rose, &on(lci(1), PacketBody::Rnr { nr: acknowledged_to(0) }));
    }
    is_cleared_at(&mut rose, &r, hung_up + GOODBYE_WAIT);
}

#[test]
fn a_goodbye_is_given_180_seconds_more_when_part_of_what_it_waits_on_is_acknowledged() {
    let (mut rose, r, _reader, _writer, hung_up) = hung_up_after(&[b"one", b"two"]);
    let acknowledged = hung_up + Duration::from_secs(100);
    step_at(&mut rose, acknowledged);
    r.sends(&mut rose, &on(lci(1), PacketBody::Rr { nr: acknowledged_to(1) }));
    is_cleared_at(&mut rose, &r, acknowledged + GOODBYE_WAIT);
}

#[test]
fn a_goodbye_is_given_180_seconds_more_when_the_call_is_accepted() {
    let (mut rose, _l, r) = switching();
    let (_reader, writer) = place_call(&mut rose);
    let hung_up = hangs_up_after(&mut rose, &writer, &[b"73"]);
    let _ = r.heard();
    let accepted = hung_up + GOODBYE_WAIT - SECOND;
    step_at(&mut rose, accepted);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(r.heard(), vec![on(lci(1), data(0, 0, b"73"))]);
    is_cleared_at(&mut rose, &r, accepted + GOODBYE_WAIT);
}

#[test]
fn a_goodbye_to_a_call_never_accepted_clears_it_at_180_seconds_before_t1_runs_out() {
    let (mut rose, _l, r) = switching();
    let (_reader, writer) = place_call(&mut rose);
    let hung_up = hangs_up_after(&mut rose, &writer, &[b"73"]);
    let _ = r.heard();
    is_cleared_at(&mut rose, &r, hung_up + GOODBYE_WAIT);
}

#[test]
fn a_goodbye_keeps_its_time_when_its_call_is_sent_to_the_next_alternative() {
    let (mut rose, _l, r, m) = switching_three();
    let (_reader, writer) = place_call(&mut rose);
    let hung_up = hangs_up_after(&mut rose, &writer, &[b"73"]);
    let [request] = &r.heard()[..] else {
        panic!("one CALL REQUEST");
    };
    step_at(&mut rose, hung_up + Duration::from_secs(100));
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::NotObtainable)));
    assert_eq!(m.heard(), vec![switched(request, lci(1))]);
    is_cleared_at(&mut rose, &m, hung_up + GOODBYE_WAIT);
}

#[test]
fn a_session_that_goes_after_it_hung_up_does_not_make_its_goodbye_wait_longer() {
    let (mut rose, r, reader, writer, hung_up) = hung_up_after(&[b"73"]);
    step_at(&mut rose, hung_up + Duration::from_secs(100));
    drop((reader, writer));
    settle(&mut rose);
    is_cleared_at(&mut rose, &r, hung_up + GOODBYE_WAIT);
}

#[test]
fn a_hold_back_due_with_the_goodbyes_timer_does_not_end_the_call_before_its_clear_is_confirmed() {
    let (mut rose, r, mut reader, _writer, hung_up) = hung_up_after(&[b"73"]);
    let expires = hung_up + GOODBYE_WAIT;
    step_at(&mut rose, expires - HOLD_BACK);
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"CQ")));
    let _ = told(&mut reader);
    is_cleared_at(&mut rose, &r, expires);

    step_at(&mut rose, expires + T3 - SECOND);
    assert_eq!(told(&mut reader), vec![]);
    step_at(&mut rose, expires + T3);
    assert_eq!(told(&mut reader), vec![Received::Closed(Closed::Timeout)]);
}

#[test]
fn a_hold_back_due_in_the_wake_that_finds_a_call_idle_does_not_end_it_before_its_clear_is_confirmed()
 {
    let (mut rose, _l, r) = switching();
    let settings = vec![
        Setting::Idle(Some(HOLD_BACK - SECOND)),
        Setting::HoldBack(HOLD_BACK),
        Setting::T3(T3),
    ];
    let options = urf::packet::wire::Settings::new(settings).expect("settings of a call");
    let call = Dial { options, ..dial(THERE, id("VK2DOT")) };
    let (mut reader, _writer) = dialed(&mut rose, call);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    r.sends(&mut rose, &on(lci(1), data(0, 0, b"CQ")));
    let _ = (r.heard(), told(&mut reader));

    let woke = rose.now + HOLD_BACK;
    step_at(&mut rose, woke);
    assert_eq!(r.heard(), vec![on(lci(1), clear_request(Cause::DteOriginated))]);
    step_at(&mut rose, woke + T3 - SECOND);
    assert_eq!(told(&mut reader), vec![]);
    step_at(&mut rose, woke + T3);
    assert_eq!(told(&mut reader), vec![Received::Closed(Closed::Idle)]);
}

fn quiesces_until_the_goodbye_expires(rose: &mut Rose, neighbor: &Neighbor, begun: Instant) {
    let _down = quiesced(rose);
    settle(rose);
    for seconds in [60, 120, 170] {
        step_at(rose, begun + Duration::from_secs(seconds));
    }
    is_cleared_at(rose, neighbor, begun + GOODBYE_WAIT);
    neighbor.sends(rose, &on(lci(1), PacketBody::ClearConfirmation));
    rose.tend();
}

#[test]
fn a_switch_that_quiesces_waits_180_seconds_for_what_a_call_has_out_and_says_it_is_stopping() {
    let (mut rose, _l, r) = switching();
    let (mut reader, writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    writer.try_send(Pid::NoLayer3, Bytes::from_static(b"73")).expect("room for the piece");
    settle(&mut rose);
    let _ = (r.heard(), told(&mut reader));

    let begun = rose.now;
    quiesces_until_the_goodbye_expires(&mut rose, &r, begun);
    assert_eq!(told(&mut reader), vec![Received::Closed(Closed::DaemonShutdown)]);
}

#[test]
fn a_call_hung_up_on_before_the_switch_quiesced_still_times_out() {
    let (mut rose, r, mut reader, _writer, hung_up) = hung_up_after(&[b"73"]);
    quiesces_until_the_goodbye_expires(&mut rose, &r, hung_up);
    assert_eq!(told(&mut reader), vec![Received::Closed(Closed::Timeout)]);
}
