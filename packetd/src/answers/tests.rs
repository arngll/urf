// SPDX-License-Identifier: ISC

use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use urf::ax25::codec::Unnumbered;
use urf::packet::link::{Framing, Mode, Modulation};
use urf::station::testing::id;
use urf_protocol::ax25::{Final, Poll};

use super::*;
use crate::port;

impl Answers {
    pub(crate) fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}

fn n7lem_on(port: u16) -> LinkKey {
    LinkKey::between(port::num(port), "N7LEM", "KZ2X-7")
}

fn response(kind: Unnumbered, last: Final) -> Frame {
    Frame::response_u(id("KZ2X-7"), id("N7LEM"), kind, last)
        .with_info(Bytes::from_static(b"1 loop"))
}

fn hears(answers: &Answers, key: &LinkKey, frame: &Frame) -> bool {
    answers.heard(key, &Addressed::parse(&frame.encode()).unwrap(), None, Instant::now())
}

#[test]
fn a_test_response_with_f_set_goes_to_the_test_waiting_with_how_and_when_it_came() {
    let answers = Answers::default();
    let mut awaiting = answers.expect(n7lem_on(1), Question::Test).unwrap();
    let frame = response(Unnumbered::Test, Final::Final);
    let reception = Reception {
        mode: Some(Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc }),
        level: 0.25,
        noise_floor: 0.125,
        snr_db: 6.0,
        corrected: None,
    };
    let at = Instant::now() + Duration::from_secs(1);
    let heard = Addressed::parse(&frame.encode()).unwrap();
    assert!(answers.heard(&n7lem_on(1), &heard, Some(reception), at));
    let answer = awaiting.answer().now_or_never().flatten();
    assert_eq!(answer, Some(Answer { frame, reception: Some(reception), at }));
}

#[test]
fn what_is_no_answer_to_a_test_is_left_for_others() {
    let answers = Answers::default();
    let mut awaiting = answers.expect(n7lem_on(1), Question::Test).unwrap();
    let command = Frame::command_u(id("KZ2X-7"), id("N7LEM"), Unnumbered::Test, Poll::Poll);
    for frame in [
        command,
        response(Unnumbered::Test, Final::NotFinal),
        response(Unnumbered::Dm, Final::Final),
        response(Unnumbered::Xid, Final::Final),
    ] {
        assert!(!hears(&answers, &n7lem_on(1), &frame), "{frame:?}");
    }
    let answer = response(Unnumbered::Test, Final::Final);
    for other in [n7lem_on(2), LinkKey::between(port::num(1), "W1AW", "KZ2X-7")] {
        assert!(!hears(&answers, &other, &answer), "{other:?}");
    }
    assert_eq!(awaiting.answer().now_or_never(), None);
}

#[test]
fn an_xid_is_answered_by_an_xid_a_dm_or_an_frmr() {
    let answers = Answers::default();
    for (kind, last) in [
        (Unnumbered::Xid, Final::Final),
        (Unnumbered::Dm, Final::Final),
        (Unnumbered::Frmr, Final::Final),
        (Unnumbered::Frmr, Final::NotFinal),
    ] {
        let mut awaiting = answers.expect(n7lem_on(1), Question::Xid).unwrap();
        let frame = response(kind, last);
        assert!(hears(&answers, &n7lem_on(1), &frame), "{frame:?}");
        let answer = awaiting.answer().now_or_never().flatten().unwrap();
        assert_eq!(answer.frame, frame);
    }
}

#[test]
fn what_is_no_answer_to_an_xid_is_left_for_others() {
    let answers = Answers::default();
    let mut awaiting = answers.expect(n7lem_on(1), Question::Xid).unwrap();
    let command = Frame::command_u(id("KZ2X-7"), id("N7LEM"), Unnumbered::Xid, Poll::Poll);
    for frame in [
        command,
        response(Unnumbered::Xid, Final::NotFinal),
        response(Unnumbered::Dm, Final::NotFinal),
        response(Unnumbered::Test, Final::Final),
        response(Unnumbered::Ua, Final::Final),
    ] {
        assert!(!hears(&answers, &n7lem_on(1), &frame), "{frame:?}");
    }
    assert_eq!(awaiting.answer().now_or_never(), None);
}

#[test]
fn a_link_takes_over_from_an_xid_and_leaves_a_test_waiting() {
    let answers = Answers::default();
    let mut xid = answers.expect(n7lem_on(1), Question::Xid).unwrap();
    let mut test = answers.expect(n7lem_on(2), Question::Test).unwrap();
    answers.leave_xid_to_link(&n7lem_on(1));
    answers.leave_xid_to_link(&n7lem_on(2));
    assert_eq!(xid.answer().now_or_never(), Some(None));
    assert!(!hears(&answers, &n7lem_on(1), &response(Unnumbered::Xid, Final::Final)));
    assert!(hears(&answers, &n7lem_on(2), &response(Unnumbered::Test, Final::Final)));
    assert!(test.answer().now_or_never().flatten().is_some());
    drop(xid);
    assert!(answers.expect(n7lem_on(1), Question::Xid).is_some());
}

#[test]
fn a_station_is_asked_one_question_at_a_time_from_one_address() {
    let answers = Answers::default();
    let awaiting = answers.expect(n7lem_on(1), Question::Test);
    assert!(awaiting.is_some());
    assert!(answers.expect(n7lem_on(1), Question::Test).is_none());
    assert!(answers.expect(n7lem_on(1), Question::Xid).is_none());
    assert!(answers.expect(n7lem_on(2), Question::Test).is_some());
    drop(awaiting);
    assert!(answers.expect(n7lem_on(1), Question::Test).is_some());
}

#[test]
fn a_wait_given_up_is_gone_and_its_answer_is_nobodys() {
    let answers = Answers::default();
    drop(answers.expect(n7lem_on(1), Question::Test));
    assert!(answers.is_empty());
    assert!(!hears(&answers, &n7lem_on(1), &response(Unnumbered::Test, Final::Final)));
}
