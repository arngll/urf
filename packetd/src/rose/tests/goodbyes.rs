// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf_protocol::ax25::Pid;
use urf_protocol::seq::{Mod8, Seq};

use super::super::Rose;
use super::*;
use crate::session::{Closed, Reader, Received, Writer};

const GOODBYE_WAIT: Duration = Duration::from_secs(180);
const HOLD_BACK: Duration = Duration::from_secs(5);
const T1: Duration = Duration::from_secs(200);
const T2: Duration = Duration::from_secs(180);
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
fn a_goodbye_waits_180_seconds_for_an_interrupt_the_far_end_does_not_confirm() {
    let (mut rose, _l, r) = switching();
    let (mut reader, writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    assert_eq!(interrupts(&mut rose, &r, b"\x01"), Ok(()));
    let hung_up = hangs_up_after(&mut rose, &writer, &[]);
    let _ = (r.heard(), told(&mut reader));
    is_cleared_at(&mut rose, &r, hung_up + GOODBYE_WAIT);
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

fn writes(rose: &mut Rose, writer: &Writer, text: &'static [u8]) {
    writer.try_send(Pid::NoLayer3, Bytes::from_static(text)).expect("room for the text");
    settle(rose);
}

fn quiesces(rose: &mut Rose) {
    let _down = quiesced(rose);
    settle(rose);
}

fn is_told_packetd_is_stopping(rose: &mut Rose, neighbor: &Neighbor, reader: &mut Reader) {
    neighbor.sends(rose, &on(lci(1), PacketBody::ClearConfirmation));
    rose.tend();
    assert_eq!(told(reader), vec![Received::Closed(Closed::DaemonShutdown)]);
}

#[test]
fn a_switch_that_quiesces_waits_180_seconds_for_what_a_call_has_out_and_says_it_is_stopping() {
    let (mut rose, _l, r) = switching();
    let (mut reader, writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    writes(&mut rose, &writer, b"73");
    let _ = (r.heard(), told(&mut reader));

    let asked = rose.now;
    quiesces(&mut rose);
    is_cleared_at(&mut rose, &r, asked + GOODBYE_WAIT);
    is_told_packetd_is_stopping(&mut rose, &r, &mut reader);
}

#[test]
fn a_call_hung_up_on_before_the_switch_quiesced_says_it_is_stopping_too() {
    let (mut rose, r, mut reader, _writer, hung_up) = hung_up_after(&[b"73"]);
    step_at(&mut rose, hung_up + Duration::from_secs(60));
    quiesces(&mut rose);
    is_cleared_at(&mut rose, &r, hung_up + GOODBYE_WAIT);
    is_told_packetd_is_stopping(&mut rose, &r, &mut reader);
}

#[test]
fn a_call_not_accepted_before_t1_runs_out_while_the_switch_quiesces_says_it_is_stopping() {
    let (mut rose, _l, r) = switching();
    let placed = rose.now;
    let (mut reader, writer) = place_call(&mut rose);
    writes(&mut rose, &writer, b"73");
    let _ = (r.heard(), told(&mut reader));

    step_at(&mut rose, placed + Duration::from_secs(100));
    quiesces(&mut rose);
    is_cleared_at(&mut rose, &r, placed + T1);
    is_told_packetd_is_stopping(&mut rose, &r, &mut reader);
}

#[test]
fn a_reset_not_confirmed_before_t2_runs_out_while_the_switch_quiesces_says_it_is_stopping() {
    let (mut rose, _l, r) = switching();
    let (mut reader, writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    let _ = r.heard();
    let reset = rose.now;
    r.sends(&mut rose, &on(lci(1), data(3, 0, b"CQ")));
    writes(&mut rose, &writer, b"73");
    let _ = (r.heard(), told(&mut reader));

    step_at(&mut rose, reset + Duration::from_secs(100));
    quiesces(&mut rose);
    is_cleared_at(&mut rose, &r, reset + T2);
    is_told_packetd_is_stopping(&mut rose, &r, &mut reader);
}

#[test]
fn a_call_that_is_idle_for_too_long_while_the_switch_quiesces_says_it_is_stopping() {
    let (mut rose, _l, r) = switching();
    let call = Dial { options: asked_for(), ..dial(THERE, id("VK2DOT")) };
    let (mut reader, writer) = dialed(&mut rose, call);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    writes(&mut rose, &writer, b"73");
    let _ = (r.heard(), told(&mut reader));

    let written = rose.now;
    quiesces(&mut rose);
    is_cleared_at(&mut rose, &r, written + Duration::from_secs(60));
    is_told_packetd_is_stopping(&mut rose, &r, &mut reader);
}

#[test]
fn a_call_the_far_end_clears_while_the_switch_quiesces_says_what_the_far_end_did() {
    let (mut rose, _l, r) = switching();
    let (mut reader, writer) = place_call(&mut rose);
    r.sends(&mut rose, &on(lci(1), PacketBody::CallAccepted));
    writes(&mut rose, &writer, b"73");
    let _ = (r.heard(), told(&mut reader));

    quiesces(&mut rose);
    r.sends(&mut rose, &on(lci(1), clear_request(Cause::OutOfOrder)));
    rose.tend();
    let cause = Cause::OutOfOrder;
    let cleared = Closed::Cleared { cause, diagnostic: 0, failed_at: None, local: false };
    assert_eq!(told(&mut reader), vec![Received::Closed(cleared)]);
}
