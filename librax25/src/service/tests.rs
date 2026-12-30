// SPDX-License-Identifier: ISC

use libc::{c_char, c_int};
use proptest::prelude::*;
use rax25_wire::{Head, Reply, ReplyHead};

use super::{
    Answer, Attachment, Control, Failure, OnSignal, address_of, checked_reply_length, errno_of,
    fits_in_a_message, lost, not_connected,
};
use crate::descriptor::Descriptor;
use crate::errno::Errno;

const PATH_ROOM: usize = 108;

fn answer(reply: ReplyHead, attached: Option<c_int>) -> Answer {
    Answer { reply, data_length: 0, attached: attached.map(Descriptor::new) }
}

fn result(reply: ReplyHead) -> Result<c_int, Errno> {
    answer(reply, None).result()
}

fn read(message: &[u8]) -> Result<Answer, Failure> {
    let mut head = [0; ReplyHead::LONGEST];
    let length = message.len().min(head.len());
    head[..length].copy_from_slice(&message[..length]);
    Answer::read(&head, message.len())
}

fn failure(errno: c_int) -> Failure {
    Failure::Errno(Errno(errno))
}

#[test]
fn a_call_returns_what_the_reply_says() {
    assert_eq!(result(ReplyHead::Done { result: 0 }), Ok(0));
    assert_eq!(result(ReplyHead::Done { result: 256 }), Ok(256));
    assert_eq!(
        result(ReplyHead::Failed { errno: libc::ECONNREFUSED }),
        Err(Errno(libc::ECONNREFUSED))
    );
}

#[test]
fn a_result_that_is_not_an_int_or_a_request_to_fill_is_a_protocol_error() {
    assert_eq!(result(ReplyHead::Done { result: 0x8000_0000 }), Err(Errno(libc::EPROTO)));
    assert_eq!(result(ReplyHead::Fill), Err(Errno(libc::EPROTO)));
}

#[test]
fn a_call_that_makes_a_descriptor_returns_the_one_attached() {
    let done = ReplyHead::Done { result: 0 };
    assert_eq!(answer(done, Some(7)).descriptor(), Ok(Descriptor::new(7)));
}

#[test]
fn a_reply_that_lost_its_descriptor_found_no_room_for_it() {
    let done = ReplyHead::Done { result: 0 };
    assert_eq!(answer(done, None).descriptor(), Err(Errno(libc::EMFILE)));
}

#[test]
fn a_call_that_makes_no_descriptor_fails_as_the_reply_says() {
    let failed = ReplyHead::Failed { errno: libc::ESOCKTNOSUPPORT };
    assert_eq!(answer(failed, None).descriptor(), Err(Errno(libc::ESOCKTNOSUPPORT)));
    assert_eq!(answer(ReplyHead::Fill, None).descriptor(), Err(Errno(libc::EPROTO)));
}

#[test]
fn an_answer_has_the_length_of_the_data_after_its_head() {
    let done = ReplyHead::Done { result: 5 };
    let expected = |data_length| Ok(Answer { reply: done, data_length, attached: None });
    assert_eq!(read(b"\x01\x01\x05\0\0\0\0\0\0\0"), expected(0));
    assert_eq!(read(b"\x01\x01\x05\0\0\0\0\0\0\0KZ2X"), expected(4));
}

#[test]
fn an_answer_that_reports_an_error_or_asks_for_filler_has_no_data() {
    let expected = |reply| Ok(answer(reply, None));
    assert_eq!(read(b"\x01\x02\x6f\0\0\0"), expected(ReplyHead::Failed { errno: 111 }));
    assert_eq!(read(b"\x01\x03"), expected(ReplyHead::Fill));
}

#[test]
fn a_reply_that_does_not_read_is_a_protocol_error() {
    let messages: [&[u8]; 6] = [
        b"\x01",
        b"\x02\x01\0\0\0\0\0\0\0\0",
        b"\x01\x04",
        b"\x01\x01\0\0\0\0\0\0\0",
        b"\x01\x02\x6f\0\0\0\0",
        b"\x01\x03\0",
    ];
    for message in messages {
        assert_eq!(read(message), Err(failure(libc::EPROTO)), "{}", message.escape_ascii());
    }
}

#[test]
fn a_reply_of_no_octets_is_a_connection_that_closed() {
    assert_eq!(checked_reply_length(0), Err(Failure::Absent));
}

#[test]
fn a_reply_is_at_most_65536_octets() {
    assert_eq!(checked_reply_length(1), Ok(1));
    assert_eq!(checked_reply_length(65_536), Ok(65_536));
    assert_eq!(checked_reply_length(65_537), Err(failure(libc::EPROTO)));
}

#[test]
fn a_request_is_at_most_65536_octets_with_its_head() {
    assert_eq!(fits_in_a_message(&Head::bind(), 65_534), Ok(()));
    assert_eq!(fits_in_a_message(&Head::bind(), 65_535), Err(failure(libc::EMSGSIZE)));
    assert_eq!(fits_in_a_message(&Head::send_to(0, 16), 65_526), Ok(()));
    assert_eq!(fits_in_a_message(&Head::send_to(0, 16), 65_527), Err(failure(libc::EMSGSIZE)));
    assert_eq!(fits_in_a_message(&Head::bind(), usize::MAX), Err(failure(libc::EMSGSIZE)));
}

#[test]
fn a_step_that_a_signal_interrupts_is_repeated_unless_the_signal_ends_the_call() {
    let interrupted = Errno(libc::EINTR);
    assert!(OnSignal::Restart.repeats_after(interrupted));
    assert!(OnSignal::Blocked.repeats_after(interrupted));
    assert!(!OnSignal::Interrupt.repeats_after(interrupted));
}

#[test]
fn a_step_that_fails_otherwise_is_not_repeated() {
    for on_signal in [OnSignal::Restart, OnSignal::Blocked, OnSignal::Interrupt] {
        assert!(!on_signal.repeats_after(Errno(libc::EAGAIN)), "{on_signal:?}");
    }
}

#[test]
fn a_connection_that_breaks_means_lsockemud_is_gone() {
    for on_signal in [OnSignal::Restart, OnSignal::Blocked, OnSignal::Interrupt] {
        assert_eq!(lost(Errno(libc::ECONNRESET), on_signal), Failure::Absent, "{on_signal:?}");
        assert_eq!(lost(Errno(libc::EPIPE), on_signal), Failure::Absent, "{on_signal:?}");
    }
}

#[test]
fn a_step_that_outlasts_its_limit_times_out_and_only_blocked_signals_set_a_limit() {
    let again = Errno(libc::EAGAIN);
    assert_eq!(lost(again, OnSignal::Blocked), failure(libc::ETIMEDOUT));
    assert_eq!(lost(again, OnSignal::Restart), failure(libc::EAGAIN));
    assert_eq!(lost(again, OnSignal::Interrupt), failure(libc::EAGAIN));
}

#[test]
fn any_other_error_on_the_connection_is_the_calls() {
    assert_eq!(lost(Errno(libc::EINTR), OnSignal::Interrupt), failure(libc::EINTR));
    assert_eq!(lost(Errno(libc::EFAULT), OnSignal::Restart), failure(libc::EFAULT));
}

#[test]
fn lsockemud_is_absent_when_nothing_listens_at_its_path() {
    for on_signal in [OnSignal::Restart, OnSignal::Blocked, OnSignal::Interrupt] {
        let connecting = |errno| not_connected(Errno(errno), on_signal);
        assert_eq!(connecting(libc::ENOENT), Failure::Absent, "{on_signal:?}");
        assert_eq!(connecting(libc::ECONNREFUSED), Failure::Absent, "{on_signal:?}");
    }
}

#[test]
fn connecting_to_lsockemud_fails_otherwise_as_any_step_does() {
    let blocked = |errno| not_connected(Errno(errno), OnSignal::Blocked);
    assert_eq!(blocked(libc::EAGAIN), failure(libc::ETIMEDOUT));
    assert_eq!(blocked(libc::EACCES), failure(libc::EACCES));
    assert_eq!(blocked(libc::ECONNRESET), Failure::Absent);
}

#[test]
fn a_call_about_a_socket_whose_lsockemud_is_gone_fails_with_enotconn() {
    assert_eq!(errno_of(Failure::Absent), Errno(libc::ENOTCONN));
    assert_eq!(errno_of(failure(libc::EINTR)), Errno(libc::EINTR));
}

#[test]
fn only_a_whole_control_message_of_the_socket_level_has_a_descriptor() {
    let rights = Control { length: 20, level: libc::SOL_SOCKET, kind: libc::SCM_RIGHTS };
    assert_eq!(rights.attachment(), Attachment::Descriptor);
    assert_eq!(Control { length: 24, ..rights }.attachment(), Attachment::Descriptor);
    assert_eq!(Control { length: 19, ..rights }.attachment(), Attachment::Nothing);
    assert_eq!(Control { length: 0, ..rights }.attachment(), Attachment::Nothing);
    assert_eq!(Control { level: libc::IPPROTO_IP, ..rights }.attachment(), Attachment::Nothing);
}

#[test]
fn a_control_message_has_as_many_descriptors_as_its_length_says() {
    let rights = Control { length: 24, level: libc::SOL_SOCKET, kind: libc::SCM_RIGHTS };
    assert_eq!(rights.descriptors(), 2);
    assert_eq!(Control { length: 20, ..rights }.descriptors(), 1);
    assert_eq!(Control { length: 16, ..rights }.descriptors(), 0);
    assert_eq!(Control { length: 0, ..rights }.descriptors(), 0);
}

#[test]
fn only_a_control_message_of_rights_at_the_socket_level_has_descriptors_to_count() {
    let rights = Control { length: 24, level: libc::SOL_SOCKET, kind: libc::SCM_RIGHTS };
    assert_eq!(Control { level: libc::IPPROTO_IP, ..rights }.descriptors(), 0);
    assert_eq!(Control { kind: libc::SCM_CREDENTIALS, ..rights }.descriptors(), 0);
    assert_eq!(Control { kind: 4, ..rights }.descriptors(), 0);
}

#[test]
fn a_descriptor_of_the_sending_process_is_told_from_one_that_was_sent() {
    let process = Control { length: 20, level: libc::SOL_SOCKET, kind: 4 };
    assert_eq!(process.attachment(), Attachment::ProcessDescriptor);
    let credentials = Control { kind: libc::SCM_CREDENTIALS, ..process };
    assert_eq!(credentials.attachment(), Attachment::Nothing);
}

#[test]
fn the_address_of_lsockemud_is_its_path_and_a_null() {
    let (address, length) = address_of(b"/run/s").unwrap();
    assert_eq!(c_int::from(address.sun_family), libc::AF_UNIX);
    assert_eq!(address.sun_path[..7], [47, 114, 117, 110, 47, 115, 0]);
    assert_eq!(length, 9);
}

#[test]
fn a_path_too_long_for_an_address_means_lsockemud_is_absent() {
    assert_eq!(address_of(&[b'a'; 107]).map(|(_, length)| length), Ok(110));
    assert_eq!(address_of(&[b'a'; 108]).map(|(_, length)| length), Err(Failure::Absent));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_path_is_in_the_address_as_written_and_a_null_follows_it(
        path in proptest::collection::vec(any::<u8>(), 0..140),
    ) {
        match address_of(&path) {
            Ok((address, length)) => {
                let written: Vec<c_char> = path.iter().map(|&octet| octet as c_char).collect();
                prop_assert_eq!(&address.sun_path[..path.len()], &written[..]);
                prop_assert!(address.sun_path[path.len()..].iter().all(|&octet| octet == 0));
                prop_assert_eq!(length as usize, 2 + path.len() + 1);
            }
            Err(failure) => {
                prop_assert_eq!(failure, Failure::Absent);
                prop_assert!(path.len() >= PATH_ROOM);
            }
        }
    }

    #[test]
    fn an_answer_reads_back_as_lsockemud_wrote_it(
        reply in prop_oneof![
            (any::<i64>(), proptest::collection::vec(any::<u8>(), 0..48))
                .prop_map(|(result, data)| Reply::Done { result, data }),
            any::<i32>().prop_map(|errno| Reply::Failed { errno }),
            Just(Reply::Fill),
        ],
    ) {
        let (head, data_length) = match &reply {
            Reply::Done { result, data } => (ReplyHead::Done { result: *result }, data.len()),
            Reply::Failed { errno } => (ReplyHead::Failed { errno: *errno }, 0),
            Reply::Fill => (ReplyHead::Fill, 0),
        };
        prop_assert_eq!(read(&reply.write()), Ok(Answer { reply: head, data_length, attached: None }));
    }

    #[test]
    fn a_reply_of_any_octets_is_an_answer_or_a_protocol_error(
        message in proptest::collection::vec(prop_oneof![0..5u8, any::<u8>()], 1..32),
    ) {
        match read(&message) {
            Ok(answer) => prop_assert!(answer.data_length < message.len()),
            Err(why) => prop_assert_eq!(why, failure(libc::EPROTO)),
        }
    }
}
