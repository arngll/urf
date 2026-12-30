// SPDX-License-Identifier: ISC

use std::ptr;

use libc::{socklen_t, timespec};
use proptest::prelude::*;
use rax25_wire::{Kind, Monotonic};

use super::{
    Attached, Empty, TimeLeft, attached, check_name_length, deadline, empty, flags_for_caller,
    flags_of_next, found_no_message, kept_for_next_call, read_nothing, time_left,
};
use crate::errno::Errno;

const OTHER_KINDS: [Kind; 3] = [Kind::Dgram, Kind::Raw, Kind::Packet];
const NOW: Monotonic = Monotonic { nanoseconds: 5_000_000_000 };

fn timeout(tv_sec: i64, tv_nsec: i64) -> timespec {
    timespec { tv_sec, tv_nsec }
}

fn at(nanoseconds: u64) -> Monotonic {
    Monotonic { nanoseconds }
}

#[test]
fn a_receive_of_no_octets_read_nothing_only_when_some_were_asked_for() {
    assert!(read_nothing(1, 0));
    assert!(!read_nothing(0, 0));
}

#[test]
fn a_receive_that_got_data_or_failed_did_not_read_nothing() {
    assert!(!read_nothing(256, 5));
    assert!(!read_nothing(256, -1));
    assert!(!read_nothing(0, -1));
}

#[test]
fn an_empty_message_on_a_connection_is_asked_about() {
    assert_eq!(empty(Kind::Seqpacket, 0), Empty::Ask { peeked: false });
    assert_eq!(empty(Kind::Seqpacket, libc::MSG_DONTWAIT), Empty::Ask { peeked: false });
    assert_eq!(empty(Kind::Seqpacket, libc::MSG_PEEK), Empty::Ask { peeked: true });
}

#[test]
fn a_stream_that_gives_nothing_is_asked_about() {
    assert_eq!(empty(Kind::Stream, 0), Empty::Ask { peeked: false });
    assert_eq!(empty(Kind::Stream, libc::MSG_PEEK), Empty::Ask { peeked: true });
}

#[test]
fn an_empty_message_on_any_other_socket_is_an_empty_datagram() {
    for kind in OTHER_KINDS {
        assert_eq!(empty(kind, 0), Empty::Datagram, "{kind}");
        assert_eq!(empty(kind, libc::MSG_PEEK), Empty::Datagram, "{kind}");
    }
}

#[test]
fn a_descriptor_that_comes_to_a_sequenced_packet_socket_is_a_waiting_call() {
    assert_eq!(attached(Kind::Seqpacket, 0), Attached::CallTaken);
    assert_eq!(attached(Kind::Seqpacket, libc::MSG_DONTWAIT), Attached::CallTaken);
}

#[test]
fn a_descriptor_that_comes_to_a_stream_socket_is_a_waiting_call() {
    assert_eq!(attached(Kind::Stream, 0), Attached::CallTaken);
    assert_eq!(attached(Kind::Stream, libc::MSG_PEEK), Attached::CallPeeked);
}

#[test]
fn a_call_that_was_only_looked_at_is_still_in_the_queue() {
    assert_eq!(attached(Kind::Seqpacket, libc::MSG_PEEK), Attached::CallPeeked);
    let flags = libc::MSG_PEEK | libc::MSG_TRUNC;
    assert_eq!(attached(Kind::Seqpacket, flags), Attached::CallPeeked);
}

#[test]
fn a_descriptor_that_comes_to_any_other_socket_has_the_datagrams_address() {
    for kind in OTHER_KINDS {
        assert_eq!(attached(kind, 0), Attached::Address, "{kind}");
        assert_eq!(attached(kind, libc::MSG_PEEK), Attached::Address, "{kind}");
    }
}

#[test]
fn a_negative_length_for_the_senders_name_is_invalid() {
    let name = ptr::dangling();
    assert_eq!(check_name_length(name, 0x8000_0000), Err(Errno(libc::EINVAL)));
    assert_eq!(check_name_length(name, socklen_t::MAX), Err(Errno(libc::EINVAL)));
}

#[test]
fn any_other_length_for_the_senders_name_is_accepted() {
    for length in [0, 16, 128, 0x7fff_ffff] {
        assert_eq!(check_name_length(ptr::dangling(), length), Ok(()), "{length}");
    }
}

#[test]
fn a_caller_with_no_room_for_a_name_may_give_any_length() {
    for length in [0, 16, 0x8000_0000, socklen_t::MAX] {
        assert_eq!(check_name_length(ptr::null(), length), Ok(()), "{length}");
    }
}

#[test]
fn a_timeout_ends_that_long_after_the_call_began() {
    assert_eq!(deadline(timeout(2, 500_000_000), NOW), Ok(at(7_500_000_000)));
    assert_eq!(deadline(timeout(0, 0), NOW), Ok(NOW));
    assert_eq!(deadline(timeout(0, 999_999_999), NOW), Ok(at(5_999_999_999)));
}

#[test]
fn a_timeout_that_is_negative_or_has_a_second_of_nanoseconds_is_invalid() {
    let invalid = Err(Errno(libc::EINVAL));
    assert_eq!(deadline(timeout(-1, 0), NOW), invalid);
    assert_eq!(deadline(timeout(0, -1), NOW), invalid);
    assert_eq!(deadline(timeout(0, 1_000_000_000), NOW), invalid);
}

#[test]
fn a_timeout_past_the_end_of_the_clock_ends_there() {
    assert_eq!(deadline(timeout(i64::MAX, 0), NOW), Ok(at(u64::MAX)));
}

#[test]
fn the_time_left_is_seconds_and_nanoseconds_until_the_deadline() {
    let left = time_left(at(7_500_000_000), NOW);
    assert_eq!(left, TimeLeft { seconds: 2, nanoseconds: 500_000_000 });
    assert!(!left.is_none());
    assert!(!time_left(at(5_000_000_001), NOW).is_none());
    assert!(!time_left(at(6_000_000_000), NOW).is_none());
}

#[test]
fn no_time_is_left_at_the_deadline_or_after_it() {
    let none = TimeLeft { seconds: 0, nanoseconds: 0 };
    assert_eq!(time_left(NOW, NOW), none);
    assert_eq!(time_left(at(4_999_999_999), NOW), none);
    assert!(none.is_none());
}

#[test]
fn only_the_first_message_is_waited_for_when_the_program_waits_for_one() {
    let flags = libc::MSG_WAITFORONE | libc::MSG_TRUNC;
    assert_eq!(flags_of_next(flags, 0), libc::MSG_TRUNC);
    assert_eq!(flags_of_next(flags, 1), libc::MSG_TRUNC | libc::MSG_DONTWAIT);
    assert_eq!(flags_of_next(flags, 2), libc::MSG_TRUNC | libc::MSG_DONTWAIT);
}

#[test]
fn every_message_is_waited_for_when_the_program_does_not_say() {
    assert_eq!(flags_of_next(libc::MSG_TRUNC, 0), libc::MSG_TRUNC);
    assert_eq!(flags_of_next(libc::MSG_TRUNC, 1), libc::MSG_TRUNC);
    assert_eq!(flags_of_next(libc::MSG_DONTWAIT, 1), libc::MSG_DONTWAIT);
}

#[test]
fn an_error_after_the_first_message_is_kept_for_the_next_call() {
    for errno in [libc::ETIMEDOUT, libc::ENOTCONN, libc::EINTR, libc::EINVAL, libc::EFAULT] {
        assert!(kept_for_next_call(Errno(errno)), "{errno}");
    }
}

#[test]
fn finding_no_further_message_is_no_error_to_keep() {
    assert!(!kept_for_next_call(Errno(libc::EAGAIN)));
    assert!(!kept_for_next_call(Errno(libc::EWOULDBLOCK)));
}

#[test]
fn a_pending_error_is_asked_for_when_the_first_receive_found_no_message() {
    assert!(found_no_message(Errno(libc::EAGAIN)));
    assert!(found_no_message(Errno(libc::ENOTCONN)));
}

#[test]
fn any_other_error_of_the_first_receive_is_returned_as_it_is() {
    for errno in [libc::ETIMEDOUT, libc::EINTR, libc::EINVAL, libc::EFAULT, libc::EBADF] {
        assert!(!found_no_message(Errno(errno)), "{errno}");
    }
}

#[test]
fn the_caller_is_not_told_that_our_room_for_a_descriptor_was_short() {
    let received = libc::MSG_EOR | libc::MSG_TRUNC | libc::MSG_CTRUNC;
    assert_eq!(flags_for_caller(received, 0), libc::MSG_EOR | libc::MSG_TRUNC);
}

#[test]
fn the_caller_sees_close_on_exec_only_when_it_asked_for_it() {
    let received = libc::MSG_EOR | libc::MSG_CMSG_CLOEXEC;
    assert_eq!(flags_for_caller(received, libc::MSG_PEEK), libc::MSG_EOR);
    assert_eq!(flags_for_caller(received, libc::MSG_CMSG_CLOEXEC), received);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn when_a_call_begins_all_of_its_timeout_is_left(
        seconds in 0..1_000_000_000i64,
        nanoseconds in 0..1_000_000_000i64,
        now in 0..1_000_000_000_000_000_000u64,
    ) {
        let ends = deadline(timeout(seconds, nanoseconds), at(now)).unwrap();
        let whole = TimeLeft { seconds: seconds as u64, nanoseconds: nanoseconds as u64 };
        prop_assert_eq!(time_left(ends, at(now)), whole);
    }

    #[test]
    fn any_timeout_is_invalid_or_ends_no_earlier_than_now(
        seconds in any::<i64>(),
        nanoseconds in prop_oneof![-2..1_000_000_002i64, any::<i64>()],
        now in any::<u64>(),
    ) {
        match deadline(timeout(seconds, nanoseconds), at(now)) {
            Ok(ends) => prop_assert!(ends >= at(now)),
            Err(errno) => prop_assert_eq!(errno, Errno(libc::EINVAL)),
        }
    }
}
