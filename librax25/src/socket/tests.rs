// SPDX-License-Identifier: ISC

use std::ptr;

use libc::{c_int, iovec};
use proptest::prelude::*;
use rax25_wire::ReplyHead;

use super::{
    AfterWaiting, Unsent, after_placing, after_waiting, copied_length, given_address, given_option,
    not_made, on_exec, room, unsent,
};
use crate::errno::Errno;
use crate::service::{Answer, Failure, OnExec, Waited};
use crate::signal::Handler;

const CONNECTED: ReplyHead = ReplyHead::Done { result: 0 };
const REFUSED: ReplyHead = ReplyHead::Failed { errno: libc::ECONNREFUSED };
const EVERY_WAIT: [Option<Handler>; 3] =
    [None, Some(Handler::Restarting), Some(Handler::Interrupting)];

fn answer(reply: ReplyHead) -> Answer {
    Answer { reply, data_length: 0, attached: None }
}

fn waited(reply: ReplyHead, interrupted_by: Option<Handler>) -> AfterWaiting {
    after_waiting(&Waited { answer: answer(reply), interrupted_by })
}

fn length_of(buffer: iovec) -> usize {
    buffer.iov_len
}

#[test]
fn a_socket_made_close_on_exec_has_a_descriptor_that_is() {
    assert_eq!(on_exec(libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC), OnExec::Close);
    assert_eq!(on_exec(libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK), OnExec::Keep);
}

#[test]
fn a_family_is_not_supported_when_lsockemud_does_not_run() {
    assert_eq!(not_made(Failure::Absent), Errno(libc::EAFNOSUPPORT));
}

#[test]
fn a_socket_that_could_not_be_asked_for_fails_with_the_error_of_asking() {
    assert_eq!(not_made(Failure::Errno(Errno(libc::EMFILE))), Errno(libc::EMFILE));
}

#[test]
fn a_call_that_connects_or_fails_returns_so_whether_or_not_a_handler_interrupted_it() {
    for interrupted_by in EVERY_WAIT {
        assert_eq!(waited(CONNECTED, interrupted_by), AfterWaiting::Return(Ok(0)));
        let refused = AfterWaiting::Return(Err(Errno(libc::ECONNREFUSED)));
        assert_eq!(waited(REFUSED, interrupted_by), refused);
    }
}

#[test]
fn a_call_still_being_placed_after_a_handler_interrupted_it_fills_the_socket() {
    for handler in [Handler::Restarting, Handler::Interrupting] {
        assert_eq!(waited(ReplyHead::Fill, Some(handler)), AfterWaiting::Fill(handler));
    }
}

#[test]
fn a_request_to_fill_that_no_handler_led_to_is_a_protocol_error() {
    assert_eq!(waited(ReplyHead::Fill, None), AfterWaiting::Return(Err(Errno(libc::EPROTO))));
}

#[test]
fn a_restarting_handler_leaves_connect_with_what_a_second_one_returns() {
    let placing = |reply| after_placing(Handler::Restarting, &answer(reply));
    let connecting = ReplyHead::Failed { errno: libc::EINPROGRESS };
    assert_eq!(placing(connecting), Err(Errno(libc::EINPROGRESS)));
    assert_eq!(placing(CONNECTED), Ok(0));
    assert_eq!(placing(ReplyHead::Fill), Err(Errno(libc::EPROTO)));
}

#[test]
fn an_interrupting_handler_leaves_connect_with_eintr_whatever_a_second_one_returns() {
    let placing = |reply| after_placing(Handler::Interrupting, &answer(reply));
    let connecting = ReplyHead::Failed { errno: libc::EALREADY };
    assert_eq!(placing(connecting), Err(Errno(libc::EINTR)));
    assert_eq!(placing(CONNECTED), Err(Errno(libc::EINTR)));
    assert_eq!(placing(ReplyHead::Fill), Err(Errno(libc::EINTR)));
}

#[test]
fn filler_that_is_not_sent_means_the_socket_is_full_or_a_signal_came_or_filling_failed() {
    assert_eq!(unsent(Errno(libc::EAGAIN)), Unsent::Full);
    assert_eq!(unsent(Errno(libc::EINTR)), Unsent::Interrupted);
    assert_eq!(unsent(Errno(libc::EPIPE)), Unsent::Failed(Errno(libc::EPIPE)));
}

#[test]
fn the_caller_has_room_for_as_much_as_it_says_up_to_a_whole_message() {
    assert_eq!(room(Some(0)), Ok(0));
    assert_eq!(room(Some(16)), Ok(16));
    assert_eq!(room(Some(65_536)), Ok(65_536));
    assert_eq!(room(Some(65_537)), Ok(65_536));
    assert_eq!(room(Some(0x7fff_ffff)), Ok(65_536));
}

#[test]
fn a_null_length_is_a_fault_and_a_negative_one_is_invalid() {
    assert_eq!(room(None), Err(Errno(libc::EFAULT)));
    assert_eq!(room(Some(0x8000_0000)), Err(Errno(libc::EINVAL)));
    assert_eq!(room(Some(u32::MAX)), Err(Errno(libc::EINVAL)));
}

#[test]
fn an_address_is_copied_out_as_far_as_the_caller_has_room() {
    assert_eq!(copied_length(16, 128), Ok(16));
    assert_eq!(copied_length(16, 16), Ok(16));
    assert_eq!(copied_length(16, 2), Ok(2));
    assert_eq!(copied_length(16, 0), Ok(0));
    assert_eq!(copied_length(0, 16), Ok(0));
}

#[test]
fn an_address_is_not_copied_to_a_negative_length() {
    assert_eq!(copied_length(16, 0x8000_0000), Err(Errno(libc::EINVAL)));
}

#[test]
fn an_address_from_the_caller_is_at_most_128_octets() {
    let address = ptr::dangling();
    assert_eq!(given_address(address, 0).map(length_of), Ok(0));
    assert_eq!(given_address(address, 128).map(length_of), Ok(128));
    assert_eq!(given_address(address, 129).map(length_of), Err(Errno(libc::EINVAL)));
}

#[test]
fn an_address_too_long_is_invalid_before_a_null_one_is_a_fault() {
    assert_eq!(given_address(ptr::null(), 129).map(length_of), Err(Errno(libc::EINVAL)));
    assert_eq!(given_address(ptr::null(), 16).map(length_of), Err(Errno(libc::EFAULT)));
    assert_eq!(given_address(ptr::null(), 0).map(length_of), Ok(0));
}

#[test]
fn an_option_from_the_caller_is_as_long_as_it_says() {
    let value = ptr::dangling();
    assert_eq!(given_option(value, 0).map(length_of), Ok(0));
    assert_eq!(given_option(value, 4).map(length_of), Ok(4));
    assert_eq!(given_option(value, 0x7fff_ffff).map(length_of), Ok(0x7fff_ffff));
}

#[test]
fn a_negative_option_length_is_invalid_before_a_null_value_is_a_fault() {
    let invalid = Err(Errno(libc::EINVAL));
    assert_eq!(given_option(ptr::dangling(), 0x8000_0000).map(length_of), invalid);
    assert_eq!(given_option(ptr::dangling(), u32::MAX).map(length_of), invalid);
    assert_eq!(given_option(ptr::null(), u32::MAX).map(length_of), invalid);
    assert_eq!(given_option(ptr::null(), 4).map(length_of), Err(Errno(libc::EFAULT)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn no_more_is_copied_than_there_is_or_than_there_is_room_for(
        data_length in 0..256usize,
        given in prop_oneof![0..256u32, any::<u32>()],
    ) {
        match copied_length(data_length, given) {
            Ok(copied) => {
                prop_assert!(copied <= data_length && copied <= given as usize);
                prop_assert!(copied == data_length || copied == given as usize);
            }
            Err(errno) => {
                prop_assert_eq!(errno, Errno(libc::EINVAL));
                prop_assert!(c_int::try_from(given).is_err());
            }
        }
    }

    #[test]
    fn a_length_from_the_caller_gives_room_within_it_or_is_invalid(given in any::<u32>()) {
        match room(Some(given)) {
            Ok(room) => prop_assert!(room <= 65_536 && room <= given as usize),
            Err(errno) => {
                prop_assert_eq!(errno, Errno(libc::EINVAL));
                prop_assert!(given > 0x7fff_ffff);
            }
        }
    }
}
