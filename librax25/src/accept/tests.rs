// SPDX-License-Identifier: ISC

use rax25_wire::{Kind, ReplyHead};

use super::{check_flags_and_kind, check_listening, receive_flags};
use crate::errno::Errno;
use crate::service::Answer;

const DONE: ReplyHead = ReplyHead::Done { result: 0 };

fn answer(reply: ReplyHead, data_length: usize) -> Answer {
    Answer { reply, data_length, attached: None }
}

#[test]
fn a_connection_is_accepted_with_either_flag_or_both_or_neither() {
    let both = libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
    for flags in [0, libc::SOCK_NONBLOCK, libc::SOCK_CLOEXEC, both] {
        assert_eq!(check_flags_and_kind(flags, Kind::Seqpacket), Ok(()), "{flags:#o}");
        assert_eq!(check_flags_and_kind(flags, Kind::Stream), Ok(()), "{flags:#o}");
    }
}

#[test]
fn any_other_flag_is_invalid_on_every_kind_of_socket() {
    for kind in [Kind::Seqpacket, Kind::Stream, Kind::Dgram, Kind::Raw, Kind::Packet] {
        assert_eq!(check_flags_and_kind(1, kind), Err(Errno(libc::EINVAL)), "{kind}");
        let flags = libc::SOCK_CLOEXEC | libc::O_APPEND;
        assert_eq!(check_flags_and_kind(flags, kind), Err(Errno(libc::EINVAL)), "{kind}");
    }
}

#[test]
fn a_datagram_raw_or_packet_socket_does_not_accept() {
    for kind in [Kind::Dgram, Kind::Raw, Kind::Packet] {
        assert_eq!(check_flags_and_kind(0, kind), Err(Errno(libc::EOPNOTSUPP)), "{kind}");
    }
}

#[test]
fn a_socket_that_listens_accepts_and_one_that_does_not_is_invalid() {
    assert_eq!(check_listening(&answer(DONE, 4), 1), Ok(()));
    assert_eq!(check_listening(&answer(DONE, 4), 0), Err(Errno(libc::EINVAL)));
}

#[test]
fn an_answer_that_is_not_an_int_does_not_say_whether_a_socket_listens() {
    assert_eq!(check_listening(&answer(DONE, 0), 0), Err(Errno(libc::EPROTO)));
    assert_eq!(check_listening(&answer(DONE, 3), 1), Err(Errno(libc::EPROTO)));
    assert_eq!(check_listening(&answer(DONE, 8), 1), Err(Errno(libc::EPROTO)));
}

#[test]
fn a_socket_that_cannot_be_asked_whether_it_listens_fails_as_the_reply_says() {
    let failed = ReplyHead::Failed { errno: libc::ENOTCONN };
    assert_eq!(check_listening(&answer(failed, 0), 0), Err(Errno(libc::ENOTCONN)));
    assert_eq!(check_listening(&answer(ReplyHead::Fill, 0), 0), Err(Errno(libc::EPROTO)));
}

#[test]
fn the_new_socket_is_received_close_on_exec_when_the_caller_asks_for_that() {
    let both = libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
    assert_eq!(receive_flags(libc::SOCK_CLOEXEC), libc::MSG_CMSG_CLOEXEC);
    assert_eq!(receive_flags(both), libc::MSG_CMSG_CLOEXEC);
    assert_eq!(receive_flags(libc::SOCK_NONBLOCK), 0);
    assert_eq!(receive_flags(0), 0);
}
