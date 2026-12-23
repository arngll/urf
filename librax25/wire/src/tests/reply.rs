// SPDX-License-Identifier: ISC

use proptest::collection::vec;
use proptest::prelude::*;
use rustix::io::Errno;

use super::KZ2X_1;
use super::strategy::{self, any_reply};
use crate::{Error, Reply, ReplyHead};

fn assert_wire(reply: Reply, message: &[u8]) {
    assert_eq!(reply.write(), message);
    assert_eq!(Reply::read(message), Ok(reply));
}

#[test]
fn done_carries_the_result_then_the_data() {
    let empty = Reply::Done { result: 0, data: Vec::new() };
    assert_wire(empty, &[1, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
    let uid = Reply::Done { result: 1000, data: Vec::new() };
    assert_wire(uid, &[1, 1, 0xe8, 0x03, 0, 0, 0, 0, 0, 0]);
    let address = Reply::Done { result: 0, data: KZ2X_1.to_vec() };
    assert_wire(address, &[&[1, 1, 0, 0, 0, 0, 0, 0, 0, 0], KZ2X_1].concat());
}

#[test]
fn done_carries_a_negative_result() {
    let reply = Reply::Done { result: -2, data: Vec::new() };
    let message = [1, 1, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
    assert_wire(reply, &message);
}

#[test]
fn failed_carries_the_errno() {
    assert_wire(Reply::Failed { errno: 71 }, &[1, 2, 71, 0, 0, 0]);
    assert_wire(Reply::Failed { errno: 97 }, &[1, 2, 97, 0, 0, 0]);
}

#[test]
fn fill_carries_nothing() {
    assert_wire(Reply::Fill, &[1, 3]);
}

#[test]
fn the_head_of_a_reply_is_read_without_the_data_after_it() {
    let done = [1, 1, 0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
    assert_eq!(ReplyHead::read(&done), Ok(ReplyHead::Done { result: -2 }));
    assert_eq!(ReplyHead::read(&[&done, KZ2X_1].concat()), Ok(ReplyHead::Done { result: -2 }));
    assert_eq!(ReplyHead::read(&[1, 2, 71, 0, 0, 0]), Ok(ReplyHead::Failed { errno: 71 }));
    assert_eq!(ReplyHead::read(&[1, 3]), Ok(ReplyHead::Fill));
}

#[test]
fn the_head_of_a_reply_that_carries_no_data_ends_the_message() {
    assert_eq!(ReplyHead::read(&[1, 2, 71, 0, 0, 0, 0]), Err(Error::Trailing(1)));
    assert_eq!(ReplyHead::read(&[1, 3, 0]), Err(Error::Trailing(1)));
}

#[test]
fn a_reply_that_ends_early_is_truncated() {
    assert_eq!(Reply::read(&[]), Err(Error::Truncated));
    assert_eq!(Reply::read(&[1]), Err(Error::Truncated));
    assert_eq!(Reply::read(&[1, 2, 71, 0, 0]), Err(Error::Truncated));
    assert_eq!(Reply::read(&[1, 1, 0, 0, 0, 0, 0, 0, 0]), Err(Error::Truncated));
}

#[test]
fn a_reply_of_another_version_is_refused() {
    assert_eq!(Reply::read(&[3, 3]), Err(Error::Version(3)));
    assert_eq!(Reply::read(&[0]), Err(Error::Version(0)));
}

#[test]
fn an_unknown_reply_is_refused() {
    assert_eq!(Reply::read(&[1, 0]), Err(Error::Reply(0)));
    assert_eq!(Reply::read(&[1, 4, 0, 0]), Err(Error::Reply(4)));
}

#[test]
fn octets_after_a_reply_are_refused() {
    assert_eq!(Reply::read(&[1, 3, 0]), Err(Error::Trailing(1)));
    assert_eq!(Reply::read(&[1, 2, 71, 0, 0, 0, 0]), Err(Error::Trailing(1)));
}

fn any_message() -> impl Strategy<Value = Vec<u8>> {
    let version = prop_oneof![Just(1u8), any::<u8>()];
    (version, 0u8..5, vec(any::<u8>(), 0..16))
        .prop_map(|(version, kind, rest)| [&[version, kind][..], &rest].concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_reply_reads_back_as_written(reply in any_reply()) {
        let message = reply.write();
        prop_assert_eq!(Reply::read(&message), Ok(reply));
    }

    #[test]
    fn any_message_is_refused_or_is_a_reply_written_as_it(message in any_message()) {
        if let Ok(reply) = Reply::read(&message) {
            prop_assert_eq!(reply.write(), message);
        }
    }

    #[test]
    fn any_octets_are_refused_or_are_a_reply_written_as_them(message in vec(any::<u8>(), 0..48)) {
        if let Ok(reply) = Reply::read(&message) {
            prop_assert_eq!(reply.write(), message);
        }
    }
}

#[test]
fn done_is_a_result_of_0_with_the_data() {
    assert_eq!(Reply::done(KZ2X_1.to_vec()), Reply::Done { result: 0, data: KZ2X_1.to_vec() });
}

#[test]
fn failed_carries_the_errno_as_its_number() {
    assert_eq!(Reply::failed(Errno::NOTCONN), Reply::Failed { errno: 107 });
}

#[test]
fn a_result_is_done_with_its_data_or_failed_with_its_errno() {
    assert_eq!(Reply::from_result(Ok(vec![1, 2])), Reply::Done { result: 0, data: vec![1, 2] });
    assert_eq!(Reply::from_result(Err(Errno::INVAL)), Reply::Failed { errno: 22 });
}
