// SPDX-License-Identifier: ISC

use proptest::collection::vec;
use proptest::prelude::*;

use super::KZ2X_1;
use super::strategy::{self, any_request};
use crate::{Call, Error, Head, Interrupted, Monotonic, Request};

fn assert_wire(request: Request, message: &[u8]) {
    assert_eq!(request.write(), message);
    assert_eq!(Request::read(message), Ok(request));
}

#[test]
fn each_kind_of_request_is_named_in_snake_case() {
    let socket = Request::Socket { domain: 3, kind: 5, protocol: 0 };
    let open = Request::Open { path: b"/proc/net/ax25".to_vec() };
    let interface = Request::Interface { request: 0x8927, argument: Vec::new() };
    let empty_read = Request::EmptyRead { peeked: false, entered: Monotonic { nanoseconds: 1 } };
    let call = Request::Call(Call::GetSockName);
    let requests = [socket, open, interface, empty_read, Request::GiveBack, call];
    let names = requests.map(|request| <&str>::from(&request));
    assert_eq!(names, ["socket", "open", "interface", "empty_read", "give_back", "call"]);
}

#[test]
fn socket_carries_the_domain_the_type_with_its_flags_and_the_protocol() {
    let request = Request::Socket { domain: 3, kind: 0x80805, protocol: 0 };
    let message = [1, 1, 3, 0, 0, 0, 0x05, 0x08, 0x08, 0, 0, 0, 0, 0];
    assert_wire(request, &message);
}

#[test]
fn bind_carries_the_address_as_the_rest_of_the_message() {
    let request = Request::Call(Call::Bind { address: KZ2X_1.to_vec() });
    assert_wire(request, &[&[1, 2], KZ2X_1].concat());
}

#[test]
fn connect_carries_whether_it_is_nonblocking_then_the_address() {
    let blocking = Request::Call(Call::Connect { nonblocking: false, address: KZ2X_1.to_vec() });
    assert_wire(blocking, &[&[1, 3, 0], KZ2X_1].concat());
    let nonblocking = Request::Call(Call::Connect { nonblocking: true, address: KZ2X_1.to_vec() });
    assert_wire(nonblocking, &[&[1, 3, 1], KZ2X_1].concat());
}

#[test]
fn filled_carries_the_count() {
    assert_wire(Request::Call(Call::Filled { count: 212 }), &[1, 4, 0xd4, 0, 0, 0]);
}

#[test]
fn interrupted_carries_nothing_and_is_no_request() {
    assert_eq!(Interrupted.write(), [1, 16]);
    assert_eq!(Interrupted::read(&[1, 16]), Ok(Interrupted));
    assert_eq!(Request::read(&[1, 16]), Err(Error::Operation(16)));
}

#[test]
fn a_message_that_is_not_an_interruption_is_not_read_as_one() {
    assert_eq!(Interrupted::read(&[]), Err(Error::Truncated));
    assert_eq!(Interrupted::read(&[2, 16]), Err(Error::Version(2)));
    assert_eq!(Interrupted::read(&[1, 6]), Err(Error::Operation(6)));
    assert_eq!(Interrupted::read(&[1, 16, 0]), Err(Error::Trailing(1)));
}

#[test]
fn listen_carries_the_backlog() {
    assert_wire(Request::Call(Call::Listen { backlog: 5 }), &[1, 5, 5, 0, 0, 0]);
    assert_wire(Request::Call(Call::Listen { backlog: -1 }), &[1, 5, 0xff, 0xff, 0xff, 0xff]);
}

#[test]
fn getsockname_and_getpeername_carry_nothing() {
    assert_wire(Request::Call(Call::GetSockName), &[1, 6]);
    assert_wire(Request::Call(Call::GetPeerName), &[1, 7]);
}

#[test]
fn setsockopt_carries_the_level_the_name_then_the_value() {
    let request = Request::Call(Call::SetSockOpt { level: 257, name: 1, value: vec![4, 0, 0, 0] });
    let message = [1, 8, 0x01, 0x01, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0];
    assert_wire(request, &message);
}

#[test]
fn getsockopt_carries_the_level_the_name_and_the_length() {
    let request = Request::Call(Call::GetSockOpt { level: 1, name: 4, length: 4 });
    let message = [1, 9, 1, 0, 0, 0, 4, 0, 0, 0, 4, 0, 0, 0];
    assert_wire(request, &message);
}

#[test]
fn ioctl_carries_the_request_then_the_argument() {
    let request = Request::Call(Call::Ioctl { request: 0x89e0, argument: KZ2X_1.to_vec() });
    let message = [&[1, 10, 0xe0, 0x89, 0, 0, 0, 0, 0, 0], KZ2X_1].concat();
    assert_wire(request, &message);
}

#[test]
fn shutdown_carries_how() {
    assert_wire(Request::Call(Call::Shutdown { how: 1 }), &[1, 11, 1, 0, 0, 0]);
}

#[test]
fn sendto_carries_the_flags_the_address_after_its_length_then_the_payload() {
    let request = Request::Call(Call::SendTo {
        flags: 0x40,
        address: KZ2X_1.to_vec(),
        payload: b"hi".to_vec(),
    });
    let message = [&[1, 12, 0x40, 0, 0, 0, 16, 0, 0, 0], KZ2X_1, b"hi"].concat();
    assert_wire(request, &message);
}

#[test]
fn empty_read_carries_whether_the_read_only_peeked_then_when_it_was_entered() {
    let entered = Monotonic::from_timespec(5, 7);
    let taken = Request::EmptyRead { peeked: false, entered };
    assert_wire(taken, &[1, 15, 0, 0x07, 0xf2, 0x05, 0x2a, 0x01, 0, 0, 0]);
    let peeked = Request::EmptyRead { peeked: true, entered };
    assert_wire(peeked, &[1, 15, 1, 0x07, 0xf2, 0x05, 0x2a, 0x01, 0, 0, 0]);
}

#[test]
fn give_back_carries_nothing() {
    assert_wire(Request::GiveBack, &[1, 17]);
}

#[test]
fn set_error_carries_the_errno() {
    assert_wire(Request::Call(Call::SetError { errno: 110 }), &[1, 18, 0x6e, 0, 0, 0]);
}

#[test]
fn a_monotonic_time_is_nanoseconds_and_saturates_outside_them() {
    assert_eq!(Monotonic::from_timespec(5, 7), Monotonic { nanoseconds: 5_000_000_007 });
    assert_eq!(Monotonic::from_timespec(-1, 0), Monotonic { nanoseconds: 0 });
    assert_eq!(Monotonic::from_timespec(i64::MAX, 0), Monotonic { nanoseconds: u64::MAX });
}

#[test]
fn open_carries_the_path() {
    let request = Request::Open { path: b"/proc/net/nr_nodes".to_vec() };
    assert_wire(request, &[&[1, 13], &b"/proc/net/nr_nodes"[..]].concat());
}

#[test]
fn interface_carries_the_request_then_the_argument_and_no_socket() {
    let ifreq = [
        b'a', b'x', b'0', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let request = Request::Interface { request: 0x8927, argument: ifreq.to_vec() };
    let message = [
        1, 14, 0x27, 0x89, 0, 0, 0, 0, 0, 0, b'a', b'x', b'0', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_wire(request, &message);
}

#[test]
fn a_message_that_ends_early_is_truncated() {
    assert_eq!(Request::read(&[]), Err(Error::Truncated));
    assert_eq!(Request::read(&[1]), Err(Error::Truncated));
    let socket = [1, 1, 3, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0];
    assert_eq!(Request::read(&socket), Err(Error::Truncated));
    assert_eq!(Request::read(&[1, 3]), Err(Error::Truncated));
    assert_eq!(Request::read(&[1, 14, 0x27, 0x89, 0, 0, 0, 0, 0]), Err(Error::Truncated));
}

#[test]
fn an_address_longer_than_the_rest_of_the_message_is_truncated() {
    let message = [&[1, 12, 0, 0, 0, 0, 17, 0, 0, 0], KZ2X_1].concat();
    assert_eq!(Request::read(&message), Err(Error::Truncated));
}

#[test]
fn another_version_is_refused_before_anything_else() {
    assert_eq!(Request::read(&[2, 6]), Err(Error::Version(2)));
    assert_eq!(Request::read(&[0, 99]), Err(Error::Version(0)));
    assert_eq!(Request::read(&[2]), Err(Error::Version(2)));
}

#[test]
fn an_unknown_operation_is_refused() {
    assert_eq!(Request::read(&[1, 0]), Err(Error::Operation(0)));
    assert_eq!(Request::read(&[1, 19, 0]), Err(Error::Operation(19)));
    assert_eq!(Request::read(&[1, 0xff]), Err(Error::Operation(0xff)));
}

#[test]
fn octets_after_the_last_field_are_refused() {
    assert_eq!(Request::read(&[1, 6, 0]), Err(Error::Trailing(1)));
    let listen = [1, 5, 5, 0, 0, 0, 0, 0];
    assert_eq!(Request::read(&listen), Err(Error::Trailing(2)));
}

#[test]
fn nonblocking_is_zero_or_one() {
    let message = [&[1, 3, 2], KZ2X_1].concat();
    assert_eq!(Request::read(&message), Err(Error::Bool(2)));
}

#[test]
fn peeked_is_zero_or_one() {
    assert_eq!(Request::read(&[1, 15, 2, 0, 0, 0, 0, 0, 0, 0, 0]), Err(Error::Bool(2)));
}

#[test]
fn a_head_is_the_message_up_to_what_the_program_gives() {
    assert_eq!(Head::socket(3, 0x80805, 0).octets(), [1, 1, 3, 0, 0, 0, 5, 8, 8, 0, 0, 0, 0, 0]);
    assert_eq!(Head::bind().octets(), [1, 2]);
    assert_eq!(Head::connect(true).octets(), [1, 3, 1]);
    assert_eq!(Head::filled(212).octets(), [1, 4, 0xd4, 0, 0, 0]);
    assert_eq!(Head::listen(-1).octets(), [1, 5, 0xff, 0xff, 0xff, 0xff]);
    assert_eq!(Head::get_sock_name().octets(), [1, 6]);
    assert_eq!(Head::get_peer_name().octets(), [1, 7]);
    assert_eq!(Head::set_sock_opt(257, 1).octets(), [1, 8, 1, 1, 0, 0, 1, 0, 0, 0]);
    assert_eq!(Head::get_sock_opt(1, 4, 4).octets(), [1, 9, 1, 0, 0, 0, 4, 0, 0, 0, 4, 0, 0, 0]);
    assert_eq!(Head::ioctl(0x89e0).octets(), [1, 10, 0xe0, 0x89, 0, 0, 0, 0, 0, 0]);
    assert_eq!(Head::shutdown(1).octets(), [1, 11, 1, 0, 0, 0]);
    assert_eq!(Head::send_to(0x40, 16).octets(), [1, 12, 0x40, 0, 0, 0, 16, 0, 0, 0]);
    assert_eq!(Head::open().octets(), [1, 13]);
    assert_eq!(Head::interface(0x8927).octets(), [1, 14, 0x27, 0x89, 0, 0, 0, 0, 0, 0]);
    let entered = Monotonic { nanoseconds: 7 };
    assert_eq!(Head::empty_read(true, entered).octets(), [1, 15, 1, 7, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(Head::interrupted().octets(), [1, 16]);
    assert_eq!(Head::give_back().octets(), [1, 17]);
    assert_eq!(Head::set_error(110).octets(), [1, 18, 0x6e, 0, 0, 0]);
}

fn any_message() -> impl Strategy<Value = Vec<u8>> {
    let version = prop_oneof![Just(1u8), any::<u8>()];
    (version, 0u8..=18, vec(any::<u8>(), 0..48))
        .prop_map(|(version, operation, rest)| [&[version, operation][..], &rest].concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_request_reads_back_as_written(request in any_request()) {
        let message = request.write();
        prop_assert_eq!(Request::read(&message), Ok(request));
    }

    #[test]
    fn any_message_is_refused_or_is_a_request_written_as_it(message in any_message()) {
        if let Ok(request) = Request::read(&message) {
            prop_assert_eq!(request.write(), message);
        }
    }

    #[test]
    fn any_octets_are_refused_or_are_a_request_written_as_them(message in vec(any::<u8>(), 0..48)) {
        if let Ok(request) = Request::read(&message) {
            prop_assert_eq!(request.write(), message);
        }
    }

    #[test]
    fn any_octets_are_refused_or_are_the_interruption_written_as_them(
        message in prop_oneof![any_message(), vec(any::<u8>(), 0..4)]
    ) {
        if let Ok(interrupted) = Interrupted::read(&message) {
            prop_assert_eq!(interrupted.write(), message);
        }
    }
}
