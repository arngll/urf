// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;
use std::time::Duration;

use packet_api::v1::ErrorReason;
use proptest::collection::vec;
use proptest::prelude::*;
use rustix::io::Errno;
use rustix::process::Uid;
use urf::packet::{self, Gone};
use urf::test_util::Status;
use urf::types::ax25::Hop;
use urf::types::station;
use urf::types::station::testing::id;
use urf::wire::ax25::{Ended, NotConnected, Path, Setting, Version};
use urf::wire::calls::Cause;
use urf::wire::{Bounded, Local, Malformed, status};

use super::*;
use crate::associations::Policy;
use crate::config::User;
use crate::testing::sockaddr_ax25 as full;

const AX25_FAMILY: [u8; 2] = [0x03, 0x00];
const PADDING: [u8; 3] = [0, 0, 0];
const NO_DIGIS: [u8; 4] = [0, 0, 0, 0];
const KZ2X_1: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x02];
const KZ2X_1_WRITTEN: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62];
const KZ2X_7: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x0e];
const KZ2X_7_WRITTEN: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x6e];
const N0CALL_15: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x1e];
const N0CALL_WRITTEN: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x60];
const SPACES: [u8; 7] = [0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x00];
const SO_BINDTODEVICE_NUMBER: i32 = 25;

fn sockaddr(address: &str, digipeaters: &[Slot]) -> Sockaddr {
    Sockaddr { address: id(address), digipeaters: digipeaters.to_vec(), repeated: 0 }
}

fn repeated(octets: [u8; 7]) -> [u8; 7] {
    let mut marked = octets;
    marked[6] |= 0x80;
    marked
}

#[test]
fn a_sockaddr_ax25_of_sixteen_octets_is_an_address_with_no_digipeaters() {
    let given = [&AX25_FAMILY[..], &KZ2X_1, &PADDING, &NO_DIGIS].concat();
    assert_eq!(Sockaddr::read(&given), Ok(sockaddr("KZ2X-1", &[])));
}

#[test]
fn a_sockaddr_ax25_of_sixteen_octets_has_no_digipeaters_whatever_its_count_says() {
    let given = [&AX25_FAMILY[..], &KZ2X_1, &PADDING, &[0xe8, 0x03, 0, 0]].concat();
    assert_eq!(Sockaddr::read(&given), Ok(sockaddr("KZ2X-1", &[])));
}

#[test]
fn a_full_sockaddr_ax25_carries_as_many_digipeaters_as_its_count_says() {
    let given = full(N0CALL_15, 2, &[KZ2X_7, KZ2X_1, N0CALL_15]);
    let expected =
        sockaddr("N0CALL-15", &[Slot::Address(id("KZ2X-7")), Slot::Address(id("KZ2X-1"))]);
    assert_eq!(Sockaddr::read(&given), Ok(expected));
}

#[test]
fn a_full_sockaddr_ax25_may_name_no_digipeaters_or_eight() {
    assert_eq!(Sockaddr::read(&full(KZ2X_1, 0, &[KZ2X_7])), Ok(sockaddr("KZ2X-1", &[])));
    let eight = full(KZ2X_1, 8, &[KZ2X_7; 8]);
    let expected = sockaddr("KZ2X-1", &[Slot::Address(id("KZ2X-7")); 8]);
    assert_eq!(Sockaddr::read(&eight), Ok(expected));
}

#[test]
fn a_slot_holding_the_null_address_is_null_and_not_an_address() {
    let given = full(KZ2X_1, 1, &[SPACES]);
    assert_eq!(Sockaddr::read(&given), Ok(sockaddr("KZ2X-1", &[Slot::Null])));
}

#[test]
fn the_null_address_is_compared_without_its_low_bits_and_the_ssid_octets_others() {
    let given = full(KZ2X_1, 1, &[[0x41, 0x41, 0x40, 0x40, 0x40, 0x41, 0xe1]]);
    let expected = Sockaddr { repeated: 1, ..sockaddr("KZ2X-1", &[Slot::Null]) };
    assert_eq!(Sockaddr::read(&given), Ok(expected));
}

#[test]
fn a_space_callsign_with_an_ssid_is_neither_null_nor_an_address() {
    let given = full(KZ2X_1, 1, &[[0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x02]]);
    assert_eq!(Sockaddr::read(&given), Err(Errno::INVAL));
}

#[test]
fn the_old_form_has_room_for_six_digipeaters_and_more_as_it_grows() {
    let mut old = full(KZ2X_1, 6, &[KZ2X_7; 6]);
    old.truncate(58);
    let expected = sockaddr("KZ2X-1", &[Slot::Address(id("KZ2X-7")); 6]);
    assert_eq!(Sockaddr::read(&old), Ok(expected));
    let mut seven = full(KZ2X_1, 7, &[KZ2X_7; 7]);
    seven.truncate(65);
    let expected = sockaddr("KZ2X-1", &[Slot::Address(id("KZ2X-7")); 7]);
    assert_eq!(Sockaddr::read(&seven), Ok(expected));
}

#[test]
fn each_length_from_58_to_72_is_taken() {
    for length in 58..=72 {
        let mut given = full(KZ2X_1, 1, &[KZ2X_7]);
        given.truncate(length);
        let expected = sockaddr("KZ2X-1", &[Slot::Address(id("KZ2X-7"))]);
        assert_eq!(Sockaddr::read(&given), Ok(expected), "{length}");
    }
}

#[test]
fn any_other_length_is_einval() {
    let long = full(KZ2X_1, 0, &[]).repeat(2);
    for length in [0, 1, 2, 9, 15, 17, 30, 57, 73, 144] {
        assert_eq!(Sockaddr::read(&long[..length]), Err(Errno::INVAL), "{length}");
    }
}

#[test]
fn a_family_other_than_af_ax25_is_einval() {
    for family in [[0x06, 0x00], [0x00, 0x00], [0x00, 0x03], [0x03, 0x01]] {
        let mut given = full(KZ2X_1, 0, &[]);
        given[..2].copy_from_slice(&family);
        assert_eq!(Sockaddr::read(&given), Err(Errno::INVAL), "{family:?}");
        assert_eq!(Sockaddr::read(&given[..16]), Err(Errno::INVAL), "{family:?}");
    }
}

#[test]
fn a_count_of_digipeaters_below_0_or_above_8_is_einval() {
    for count in [-1, i32::MIN, 9, 0x100] {
        let given = full(KZ2X_1, count, &[KZ2X_7; 8]);
        assert_eq!(Sockaddr::read(&given), Err(Errno::INVAL), "{count}");
    }
}

#[test]
fn a_count_of_digipeaters_beyond_the_length_is_einval() {
    let mut given = full(KZ2X_1, 7, &[KZ2X_7; 8]);
    given.truncate(64);
    assert_eq!(Sockaddr::read(&given), Err(Errno::INVAL));
    given.truncate(58);
    assert_eq!(Sockaddr::read(&given), Err(Errno::INVAL));
}

#[test]
fn an_address_that_is_no_callsign_is_einval() {
    let refused = [[0; 7], [0x96, 0xb4, 0x5c, 0xb0, 0x40, 0x40, 0x02]];
    for call in refused {
        assert_eq!(Sockaddr::read(&full(call, 0, &[])), Err(Errno::INVAL), "{call:x?}");
        assert_eq!(Sockaddr::read(&full(KZ2X_1, 1, &[call])), Err(Errno::INVAL), "{call:x?}");
    }
    assert_eq!(Sockaddr::read(&full(SPACES, 0, &[])), Err(Errno::INVAL));
}

#[test]
fn a_digipeater_past_the_count_is_not_read() {
    let given = full(KZ2X_1, 1, &[KZ2X_7, [0; 7]]);
    assert_eq!(Sockaddr::read(&given), Ok(sockaddr("KZ2X-1", &[Slot::Address(id("KZ2X-7"))])));
}

#[test]
fn the_digipeaters_up_to_the_last_one_marked_repeated_are_all_repeated() {
    let given = full(N0CALL_15, 3, &[KZ2X_1, repeated(KZ2X_7), KZ2X_1]);
    let digipeaters =
        vec![Slot::Address(id("KZ2X-1")), Slot::Address(id("KZ2X-7")), Slot::Address(id("KZ2X-1"))];
    let expected = Sockaddr { address: id("N0CALL-15"), digipeaters, repeated: 2 };
    assert_eq!(Sockaddr::read(&given), Ok(expected));
}

#[test]
fn a_digipeater_marked_repeated_past_the_count_is_not_read() {
    let given = full(KZ2X_1, 1, &[KZ2X_7, repeated(KZ2X_7)]);
    assert_eq!(Sockaddr::read(&given), Ok(sockaddr("KZ2X-1", &[Slot::Address(id("KZ2X-7"))])));
}

#[test]
fn a_lowercase_callsign_folds_to_uppercase() {
    let lowercase = [0xd6, 0xf4, 0x64, 0xf0, 0x40, 0x40, 0x02];
    assert_eq!(Sockaddr::read(&full(lowercase, 0, &[])), Ok(sockaddr("KZ2X-1", &[])));
}

#[test]
fn a_sockaddr_is_written_as_a_full_sockaddr_ax25() {
    let written = sockaddr("KZ2X-1", &[]).write();
    let expected: [u8; 72] = [
        0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(written, expected);
}

#[test]
fn a_sockaddrs_digipeaters_are_written_in_their_slots_with_their_count() {
    let digipeaters = [Slot::Address(id("KZ2X-7")), Slot::Null, Slot::Address(id("N0CALL"))];
    let written = sockaddr("KZ2X-1", &digipeaters).write();
    let expected = full(KZ2X_1_WRITTEN, 3, &[KZ2X_7_WRITTEN, SPACES, N0CALL_WRITTEN]);
    assert_eq!(written.to_vec(), expected);
}

#[test]
fn a_sockaddrs_repeated_digipeaters_are_written_marked() {
    let digipeaters =
        vec![Slot::Address(id("KZ2X-7")), Slot::Address(id("N0CALL")), Slot::Address(id("KZ2X-1"))];
    let written = Sockaddr { address: id("KZ2X-1"), digipeaters, repeated: 2 }.write();
    let marked = [repeated(KZ2X_7_WRITTEN), repeated(N0CALL_WRITTEN), KZ2X_1_WRITTEN];
    assert_eq!(written.to_vec(), full(KZ2X_1_WRITTEN, 3, &marked));
}

#[test]
fn an_unbound_name_has_a_call_of_zeros_and_its_port_in_the_first_slot() {
    let expected = full([0; 7], 1, &[SPACES]);
    assert_eq!(unbound_name(Slot::Null).to_vec(), expected);
    let expected = full([0; 7], 1, &[KZ2X_1_WRITTEN]);
    assert_eq!(unbound_name(Slot::Address(id("KZ2X-1"))).to_vec(), expected);
}

fn int(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

fn read(number: i32, value: u32) -> Result<Sockopt, Errno> {
    Sockopt::read(number, &int(value), Version::V2_0)
}

fn circuit(circuit: CircuitOption) -> Sockopt {
    Sockopt::Circuit(circuit)
}

fn socket_option(option: SocketOption) -> Sockopt {
    Sockopt::Socket(option)
}

fn window(n: u32) -> CircuitOption {
    CircuitOption::Window(Window(Bounded::new(n).unwrap()))
}

fn seconds(n: u32) -> Seconds {
    Seconds(NonZeroU32::new(n).unwrap())
}

fn paclen(n: u32) -> CircuitOption {
    CircuitOption::Paclen(Paclen(Bounded::new(n).unwrap()))
}

fn device(name: &[u8]) -> SocketOption {
    SocketOption::BindToDevice(Device(name.to_vec()))
}

#[test]
fn ax25_window_is_1_to_7() {
    assert_eq!(read(1, 1), Ok(circuit(window(1))));
    assert_eq!(read(1, 7), Ok(circuit(window(7))));
    assert_eq!(read(1, 0), Err(Errno::INVAL));
    assert_eq!(read(1, 8), Err(Errno::INVAL));
}

#[test]
fn ax25_window_is_1_to_63_with_extended_sequence_numbers() {
    let extended = |n| Sockopt::read(1, &int(n), Version::V2_2);
    assert_eq!(extended(1), Ok(circuit(window(1))));
    assert_eq!(extended(8), Ok(circuit(window(8))));
    assert_eq!(extended(63), Ok(circuit(window(63))));
    assert_eq!(extended(0), Err(Errno::INVAL));
    assert_eq!(extended(64), Err(Errno::INVAL));
}

#[test]
fn ax25_t1_t2_and_t3_are_seconds_from_1() {
    assert_eq!(read(2, 1), Ok(circuit(CircuitOption::T1(seconds(1)))));
    assert_eq!(read(5, 1), Ok(circuit(CircuitOption::T2(seconds(1)))));
    assert_eq!(read(4, 1), Ok(circuit(CircuitOption::T3(seconds(1)))));
    assert_eq!(read(2, 300), Ok(circuit(CircuitOption::T1(seconds(300)))));
    for number in [2, 5, 4] {
        assert_eq!(read(number, 0), Err(Errno::INVAL), "{number}");
    }
}

#[test]
fn ax25_n2_is_1_to_31() {
    assert_eq!(read(3, 1), Ok(circuit(CircuitOption::N2(Bounded::new(1).unwrap()))));
    assert_eq!(read(3, 31), Ok(circuit(CircuitOption::N2(Bounded::new(31).unwrap()))));
    assert_eq!(read(3, 0), Err(Errno::INVAL));
    assert_eq!(read(3, 32), Err(Errno::INVAL));
    assert_eq!(read(3, u32::MAX), Err(Errno::INVAL));
}

#[test]
fn ax25_idle_is_minutes_from_0() {
    assert_eq!(read(9, 0), Ok(circuit(CircuitOption::Idle(Minutes(0)))));
    assert_eq!(read(9, 5), Ok(circuit(CircuitOption::Idle(Minutes(5)))));
}

#[test]
fn ax25_backoff_is_none_linear_or_exponential() {
    assert_eq!(read(6, 0), Ok(socket_option(SocketOption::Backoff(Backoff::None))));
    assert_eq!(read(6, 1), Ok(socket_option(SocketOption::Backoff(Backoff::Linear))));
    assert_eq!(read(6, 2), Ok(socket_option(SocketOption::Backoff(Backoff::Exponential))));
    assert_eq!(read(6, 3), Err(Errno::INVAL));
}

#[test]
fn ax25_extseq_is_version_2_2_when_it_is_not_0() {
    assert_eq!(read(7, 0), Ok(circuit(CircuitOption::Extseq(Version::V2_0))));
    assert_eq!(read(7, 1), Ok(circuit(CircuitOption::Extseq(Version::V2_2))));
    assert_eq!(read(7, 0x100), Ok(circuit(CircuitOption::Extseq(Version::V2_2))));
}

#[test]
fn ax25_pidincl_is_on_when_it_is_not_0() {
    assert_eq!(read(8, 0), Ok(socket_option(SocketOption::Pidincl(Pidincl::Off))));
    assert_eq!(read(8, 1), Ok(socket_option(SocketOption::Pidincl(Pidincl::On))));
    assert_eq!(read(8, 2), Ok(socket_option(SocketOption::Pidincl(Pidincl::On))));
}

#[test]
fn ax25_iamdigi_is_on_when_it_is_not_0() {
    assert_eq!(read(12, 0), Ok(socket_option(SocketOption::Iamdigi(Iamdigi::Off))));
    assert_eq!(read(12, 1), Ok(socket_option(SocketOption::Iamdigi(Iamdigi::On))));
    assert_eq!(read(12, 2), Ok(socket_option(SocketOption::Iamdigi(Iamdigi::On))));
}

#[test]
fn ax25_paclen_is_16_to_65535() {
    assert_eq!(read(10, 16), Ok(circuit(paclen(16))));
    assert_eq!(read(10, 65_535), Ok(circuit(paclen(65_535))));
    assert_eq!(read(10, 15), Err(Errno::INVAL));
    assert_eq!(read(10, 65_536), Err(Errno::INVAL));
}

#[test]
fn an_options_int_is_native_endian_and_octets_after_it_are_ignored() {
    let given = [0x00, 0x01, 0x00, 0x00, 0xff, 0xff];
    assert_eq!(Sockopt::read(10, &given, Version::V2_0), Ok(circuit(paclen(256))));
}

#[test]
fn a_value_shorter_than_an_int_is_einval_before_the_number_is_looked_at() {
    for number in [1, 10, 12, 99, SO_BINDTODEVICE_NUMBER] {
        assert_eq!(Sockopt::read(number, &[1, 0, 0], Version::V2_0), Err(Errno::INVAL));
        assert_eq!(Sockopt::read(number, &[], Version::V2_0), Err(Errno::INVAL));
    }
}

#[test]
fn numbers_the_kernel_did_not_define_are_enoprotoopt() {
    for number in [0, 11, 13, 99, -1, i32::MAX] {
        assert_eq!(read(number, 1), Err(Errno::NOPROTOOPT), "{number}");
    }
}

#[test]
fn so_bindtodevice_carries_the_name_up_to_its_nul() {
    let read = |value: &[u8]| Sockopt::read(SO_BINDTODEVICE_NUMBER, value, Version::V2_0);
    assert_eq!(read(b"ax0\0"), Ok(socket_option(device(b"ax0"))));
    assert_eq!(read(b"ax0\0ax1\0"), Ok(socket_option(device(b"ax0"))));
    assert_eq!(read(b"ax12"), Ok(socket_option(device(b"ax12"))));
    assert_eq!(read(b"\0\0\0\0"), Ok(socket_option(device(b""))));
}

#[test]
fn so_bindtodevice_reads_no_more_than_fifteen_octets_of_the_name() {
    let read = Sockopt::read(SO_BINDTODEVICE_NUMBER, b"abcdefghijklmnopqrs", Version::V2_0);
    assert_eq!(read, Ok(socket_option(device(b"abcdefghijklmno"))));
}

#[test]
fn an_option_that_is_a_setting_of_a_circuit_is_that_setting() {
    let cases = [
        (window(4), Setting::Window(Bounded::new(4).unwrap())),
        (CircuitOption::T1(seconds(3)), Setting::T1(Duration::from_secs(3))),
        (CircuitOption::T2(seconds(2)), Setting::T2(Duration::from_secs(2))),
        (CircuitOption::T3(seconds(300)), Setting::T3(Some(Duration::from_secs(300)))),
        (CircuitOption::N2(Bounded::new(10).unwrap()), Setting::N2(Bounded::new(10).unwrap())),
        (CircuitOption::Idle(Minutes(0)), Setting::Idle(None)),
        (CircuitOption::Idle(Minutes(5)), Setting::Idle(Some(Duration::from_secs(300)))),
        (CircuitOption::Extseq(Version::V2_0), Setting::Version(Version::V2_0)),
        (CircuitOption::Extseq(Version::V2_2), Setting::Version(Version::V2_2)),
        (paclen(256), Setting::Paclen(Bounded::new(256).unwrap())),
    ];
    for (circuit, setting) in cases {
        assert_eq!(circuit.setting(), setting, "{circuit:?}");
    }
}

#[test]
fn a_t1_or_t2_longer_than_five_minutes_is_given_to_packetd_as_five_minutes() {
    for (asked, given) in [(299, 299), (300, 300), (301, 300), (u32::MAX, 300)] {
        let given = Duration::from_secs(given);
        assert_eq!(CircuitOption::T1(seconds(asked)).setting(), Setting::T1(given), "{asked}");
        assert_eq!(CircuitOption::T2(seconds(asked)).setting(), Setting::T2(given), "{asked}");
    }
}

#[test]
fn a_t3_longer_than_a_day_is_given_to_packetd_as_a_day() {
    for (asked, given) in [(86_399, 86_399), (86_400, 86_400), (86_401, 86_400), (u32::MAX, 86_400)]
    {
        let given = Setting::T3(Some(Duration::from_secs(given)));
        assert_eq!(CircuitOption::T3(seconds(asked)).setting(), given, "{asked}");
    }
}

#[test]
fn an_idle_timeout_longer_than_a_day_is_given_to_packetd_as_a_day() {
    let overflowing = u32::MAX / 60 + 1;
    for (asked, given) in [
        (1_439, 86_340),
        (1_440, 86_400),
        (1_441, 86_400),
        (overflowing, 86_400),
        (u32::MAX, 86_400),
    ] {
        let given = Setting::Idle(Some(Duration::from_secs(given)));
        assert_eq!(CircuitOption::Idle(Minutes(asked)).setting(), given, "{asked}");
    }
}

#[test]
fn backoff_pidincl_iamdigi_and_so_bindtodevice_are_the_sockets_own() {
    assert!(matches!(read(6, 1), Ok(Sockopt::Socket(SocketOption::Backoff(_)))));
    assert!(matches!(read(8, 1), Ok(Sockopt::Socket(SocketOption::Pidincl(_)))));
    assert!(matches!(read(12, 1), Ok(Sockopt::Socket(SocketOption::Iamdigi(_)))));
    assert!(matches!(
        read(SO_BINDTODEVICE_NUMBER, 0),
        Ok(Sockopt::Socket(SocketOption::BindToDevice(_)))
    ));
}

#[test]
fn an_option_name_is_read_from_its_number() {
    let cases = [
        (1, SockoptName::Circuit(CircuitOptionName::Window)),
        (2, SockoptName::Circuit(CircuitOptionName::T1)),
        (3, SockoptName::Circuit(CircuitOptionName::N2)),
        (4, SockoptName::Circuit(CircuitOptionName::T3)),
        (5, SockoptName::Circuit(CircuitOptionName::T2)),
        (6, SockoptName::Socket(SocketOptionName::Backoff)),
        (7, SockoptName::Circuit(CircuitOptionName::Extseq)),
        (8, SockoptName::Socket(SocketOptionName::Pidincl)),
        (9, SockoptName::Circuit(CircuitOptionName::Idle)),
        (10, SockoptName::Circuit(CircuitOptionName::Paclen)),
        (12, SockoptName::Socket(SocketOptionName::Iamdigi)),
        (25, SockoptName::Socket(SocketOptionName::BindToDevice)),
    ];
    for (number, name) in cases {
        assert_eq!(SockoptName::read(number), Ok(name), "{number}");
    }
    assert_eq!(SockoptName::read(11), Err(Errno::NOPROTOOPT));
}

#[test]
fn the_length_getsockopt_is_given_on_an_ax25_socket_is_1_or_more() {
    assert_eq!(OptionLength::ax25(0), Err(Errno::FAULT));
    assert_eq!(OptionLength::ax25(0x8000_0000), Err(Errno::FAULT));
    assert_eq!(OptionLength::ax25(u32::MAX), Err(Errno::FAULT));
    assert_eq!(OptionLength::ax25(1), Ok(OptionLength(1)));
    assert_eq!(OptionLength::ax25(0x7fff_ffff), Ok(OptionLength(0x7fff_ffff)));
}

#[test]
fn an_int_option_is_written_in_at_most_the_length_given_and_no_more_than_an_int() {
    let t1 = Sockopt::Circuit(CircuitOption::T1(seconds(10)));
    assert_eq!(t1.write(OptionLength(4)), [10, 0, 0, 0]);
    assert_eq!(t1.write(OptionLength(64)), [10, 0, 0, 0]);
    assert_eq!(t1.write(OptionLength(2)), [10, 0]);
    assert_eq!(t1.write(OptionLength(1)), [10]);
}

#[test]
fn each_option_is_written_as_the_int_the_kernel_kept() {
    let cases = [
        (Sockopt::Circuit(window(32)), [32, 0, 0, 0]),
        (Sockopt::Circuit(CircuitOption::T2(seconds(3))), [3, 0, 0, 0]),
        (Sockopt::Circuit(CircuitOption::T3(seconds(300))), [0x2c, 0x01, 0, 0]),
        (Sockopt::Circuit(CircuitOption::N2(Bounded::new(10).unwrap())), [10, 0, 0, 0]),
        (Sockopt::Circuit(CircuitOption::Idle(Minutes(5))), [5, 0, 0, 0]),
        (Sockopt::Circuit(CircuitOption::Extseq(Version::V2_0)), [0, 0, 0, 0]),
        (Sockopt::Circuit(CircuitOption::Extseq(Version::V2_2)), [1, 0, 0, 0]),
        (Sockopt::Circuit(paclen(256)), [0, 1, 0, 0]),
        (Sockopt::Socket(SocketOption::Backoff(Backoff::None)), [0, 0, 0, 0]),
        (Sockopt::Socket(SocketOption::Backoff(Backoff::Exponential)), [2, 0, 0, 0]),
        (Sockopt::Socket(SocketOption::Pidincl(Pidincl::Off)), [0, 0, 0, 0]),
        (Sockopt::Socket(SocketOption::Pidincl(Pidincl::On)), [1, 0, 0, 0]),
        (Sockopt::Socket(SocketOption::Iamdigi(Iamdigi::Off)), [0, 0, 0, 0]),
        (Sockopt::Socket(SocketOption::Iamdigi(Iamdigi::On)), [1, 0, 0, 0]),
    ];
    for (option, octets) in cases {
        assert_eq!(option.write(OptionLength(4)), octets, "{option:?}");
    }
}

#[test]
fn so_bindtodevice_is_written_as_the_name_and_its_nul_whatever_the_length() {
    assert_eq!(Sockopt::Socket(device(b"ax0")).write(OptionLength(16)), b"ax0\0");
    assert_eq!(Sockopt::Socket(device(b"ax0")).write(OptionLength(1)), b"ax0\0");
    assert_eq!(Sockopt::Socket(device(b"")).write(OptionLength(16)), b"\0");
}

#[test]
fn a_call_that_did_not_connect_is_the_errno_the_kernel_left() {
    assert_eq!(not_connected(NotConnected::Refused), Errno::CONNREFUSED);
    assert_eq!(not_connected(NotConnected::TimedOut), Errno::TIMEDOUT);
    assert_eq!(not_connected(NotConnected::FrameReject), Errno::CONNREFUSED);
    assert_eq!(not_connected(NotConnected::Unknown), Errno::CONNREFUSED);
}

#[test]
fn a_circuit_that_ended_leaves_the_errno_the_kernel_left_or_none() {
    assert_eq!(ended(Ended::Disconnected), None);
    assert_eq!(ended(Ended::Shutdown), None);
    assert_eq!(ended(Ended::DmAllAcknowledged), Some(Errno::CONNRESET));
    assert_eq!(ended(Ended::Reset), Some(Errno::CONNRESET));
    assert_eq!(ended(Ended::TimedOut), Some(Errno::TIMEDOUT));
    assert_eq!(ended(Ended::ShutdownUnacknowledged), Some(Errno::TIMEDOUT));
    assert_eq!(ended(Ended::FrameReject), Some(Errno::CONNRESET));
    assert_eq!(ended(Ended::Unknown), Some(Errno::CONNRESET));
}

#[test]
fn a_cause_of_packetds_own_is_an_errno() {
    let cases = [
        (Local::NoRoute, Errno::HOSTUNREACH),
        (Local::NoRoom, Errno::NOBUFS),
        (Local::AlreadyLinked, Errno::ADDRINUSE),
        (Local::Abandoned, Errno::CONNABORTED),
        (Local::Unanswered, Errno::TIMEDOUT),
        (Local::EndpointClosed, Errno::CONNABORTED),
        (Local::Aborted, Errno::CONNABORTED),
        (Local::Idle, Errno::TIMEDOUT),
        (Local::OwnerGone, Errno::NETDOWN),
        (Local::PortDown, Errno::NETUNREACH),
        (Local::Stopping, Errno::NETDOWN),
        (Local::Unknown, Errno::CONNABORTED),
    ];
    for (cause, errno) in cases {
        assert_eq!(errno_of_local(cause), errno, "{cause:?}");
    }
}

fn refused(reason: ErrorReason) -> packet::Error {
    packet::Error::Refused(status::refused(reason, "refused"))
}

#[test]
fn packetd_out_of_reach_is_enetdown() {
    assert_eq!(errno_of(&packet::Error::Gone(Gone::OutOfReach("gone".into()))), Errno::NETDOWN);
    assert_eq!(errno_of(&packet::Error::Gone(Gone::Ended)), Errno::NETDOWN);
    assert_eq!(errno_of(&packet::Error::Gone(Gone::Refused("no".into()))), Errno::NETDOWN);
}

#[test]
fn a_name_another_client_holds_is_eaddrinuse() {
    assert_eq!(errno_of(&refused(ErrorReason::InUse)), Errno::ADDRINUSE);
    assert_eq!(errno_of(&refused(ErrorReason::AliasInUse)), Errno::ADDRINUSE);
}

#[test]
fn an_answer_that_does_not_parse_is_eproto_and_a_refusal_without_a_reason_eio() {
    let malformed = packet::Error::Malformed(Malformed::new("field", "why"));
    assert_eq!(errno_of(&malformed), Errno::PROTO);
    assert_eq!(errno_of(&packet::Error::Refused(Status::internal("broken"))), Errno::IO);
}

#[test]
fn each_reason_packetd_refuses_a_request_for_is_an_errno() {
    let cases = [
        (ErrorReason::Unspecified, Errno::PROTO),
        (ErrorReason::Malformed, Errno::INVAL),
        (ErrorReason::NoSuchPort, Errno::ADDRNOTAVAIL),
        (ErrorReason::SourceNotBound, Errno::ADDRNOTAVAIL),
        (ErrorReason::ModeNotOffered, Errno::OPNOTSUPP),
        (ErrorReason::NotLive, Errno::INVAL),
        (ErrorReason::NotAttachedFirst, Errno::PROTO),
        (ErrorReason::NotRegistered, Errno::NETDOWN),
        (ErrorReason::StaleInstance, Errno::NETDOWN),
        (ErrorReason::NotConfigured, Errno::NETDOWN),
        (ErrorReason::NeighborInUse, Errno::BUSY),
        (ErrorReason::UnknownDescriptor, Errno::NOTCONN),
        (ErrorReason::Ended, Errno::NOTCONN),
        (ErrorReason::NeighborNotFound, Errno::HOSTUNREACH),
        (ErrorReason::RouteNotFound, Errno::HOSTUNREACH),
        (ErrorReason::ProtocolNotOffered, Errno::OPNOTSUPP),
        (ErrorReason::NoRoom, Errno::NOBUFS),
        (ErrorReason::Stopping, Errno::NETDOWN),
        (ErrorReason::ConfigurationChanged, Errno::PROTO),
        (ErrorReason::AlreadyOpen, Errno::PROTO),
    ];
    for (reason, errno) in cases {
        assert_eq!(errno_of(&refused(reason)), errno, "{reason:?}");
    }
}

fn any_slot() -> impl Strategy<Value = Slot> {
    prop_oneof![Just(Slot::Null), any::<station::Id>().prop_map(Slot::Address)]
}

#[test]
fn the_address_heard_beside_a_command_is_its_source_and_digipeaters_with_their_bits() {
    let via = [Hop { id: id("KZ2X-1"), repeated: true }, Hop { id: id("KZ2X-7"), repeated: false }];
    let kz2x_1_repeated = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0xe2];
    let kz2x_7_last = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x6f];
    let expected = full(N0CALL_WRITTEN, 2, &[kz2x_1_repeated, kz2x_7_last]);
    assert_eq!(datagram_source(id("N0CALL"), true, &via).to_vec(), expected);
}

#[test]
fn the_address_heard_beside_a_response_with_no_digipeaters_ends_at_its_source() {
    let n0call_response_last = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0xe1];
    let expected = full(n0call_response_last, 0, &[]);
    assert_eq!(datagram_source(id("N0CALL"), false, &[]).to_vec(), expected);
}

fn any_hop() -> impl Strategy<Value = Hop> {
    (any::<station::Id>(), any::<bool>()).prop_map(|(id, repeated)| Hop { id, repeated })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_address_heard_reads_back_as_its_source_and_digipeaters(
        source in any::<station::Id>(),
        command in any::<bool>(),
        via in vec(any_hop(), 0..=8),
    ) {
        let digipeaters = via.iter().map(|hop| Slot::Address(hop.id)).collect();
        let repeated = via.iter().rposition(|hop| hop.repeated).map_or(0, |last| last + 1);
        let expected = Sockaddr { address: source, digipeaters, repeated };
        prop_assert_eq!(Sockaddr::read(&datagram_source(source, command, &via)), Ok(expected));
    }
}

fn any_sockaddr() -> impl Strategy<Value = Sockaddr> {
    (any::<station::Id>(), vec(any_slot(), 0..=8)).prop_flat_map(|(address, digipeaters)| {
        let count = digipeaters.len();
        (0..=count).prop_map(move |repeated| Sockaddr {
            address,
            digipeaters: digipeaters.clone(),
            repeated,
        })
    })
}

fn any_circuit() -> impl Strategy<Value = (i32, Sockopt)> {
    prop_oneof![
        (1..=63u32).prop_map(|n| (1, circuit(window(n)))),
        (1..=u32::MAX).prop_map(|n| (2, circuit(CircuitOption::T1(seconds(n))))),
        (1..=31u32).prop_map(|n| (3, circuit(CircuitOption::N2(Bounded::new(n).unwrap())))),
        (1..=u32::MAX).prop_map(|n| (4, circuit(CircuitOption::T3(seconds(n))))),
        (1..=u32::MAX).prop_map(|n| (5, circuit(CircuitOption::T2(seconds(n))))),
        prop_oneof![Just(Version::V2_0), Just(Version::V2_2)]
            .prop_map(|version| (7, circuit(CircuitOption::Extseq(version)))),
        any::<u32>().prop_map(|n| (9, circuit(CircuitOption::Idle(Minutes(n))))),
        (16..=65_535u32).prop_map(|n| (10, circuit(paclen(n)))),
    ]
}

fn any_own() -> impl Strategy<Value = (i32, Sockopt)> {
    prop_oneof![
        prop_oneof![Just(Backoff::None), Just(Backoff::Linear), Just(Backoff::Exponential)]
            .prop_map(|backoff| (6, socket_option(SocketOption::Backoff(backoff)))),
        prop_oneof![Just(Pidincl::Off), Just(Pidincl::On)]
            .prop_map(|pidincl| (8, socket_option(SocketOption::Pidincl(pidincl)))),
        prop_oneof![Just(Iamdigi::Off), Just(Iamdigi::On)]
            .prop_map(|iamdigi| (12, socket_option(SocketOption::Iamdigi(iamdigi)))),
        "[a-z0-9]{0,15}".prop_map(|name| (25, socket_option(device(name.as_bytes())))),
    ]
}

fn any_numbered_option() -> impl Strategy<Value = (i32, Sockopt)> {
    prop_oneof![any_circuit(), any_own()]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_sockaddr_reads_back_as_written(sockaddr in any_sockaddr()) {
        prop_assert_eq!(Sockaddr::read(&sockaddr.write()), Ok(sockaddr));
    }

    #[test]
    fn any_octets_are_a_sockaddr_or_einval(octets in vec(any::<u8>(), 0..80)) {
        match Sockaddr::read(&octets) {
            Ok(_) => prop_assert!(octets.len() == 16 || (58..=72).contains(&octets.len())),
            Err(errno) => prop_assert_eq!(errno, Errno::INVAL),
        }
    }

    #[test]
    fn an_option_reads_back_as_written((number, option) in any_numbered_option()) {
        let mut value = option.write(OptionLength(16));
        value.resize(16, 0);
        prop_assert_eq!(Sockopt::read(number, &value, Version::V2_2), Ok(option));
    }

    #[test]
    fn any_option_number_and_value_are_an_option_einval_or_enoprotoopt(
        number in prop_oneof![-2..32i32, any::<i32>()],
        value in vec(any::<u8>(), 0..20),
        extended in any::<bool>(),
    ) {
        let version = if extended { Version::V2_2 } else { Version::V2_0 };
        match Sockopt::read(number, &value, version) {
            Ok(_) => prop_assert!(value.len() >= 4),
            Err(errno) => prop_assert!([Errno::INVAL, Errno::NOPROTOOPT].contains(&errno)),
        }
    }
}

#[test]
fn a_call_that_fails_is_the_errno_of_its_cause() {
    let cases = [
        (packet::NotConnected::Failed(Cause::Protocol(NotConnected::Refused)), Errno::CONNREFUSED),
        (packet::NotConnected::Failed(Cause::Protocol(NotConnected::TimedOut)), Errno::TIMEDOUT),
        (packet::NotConnected::Failed(Cause::Local(Local::NoRoute)), Errno::HOSTUNREACH),
        (packet::NotConnected::Failed(Cause::Local(Local::PortDown)), Errno::NETUNREACH),
        (packet::NotConnected::Error(packet::Error::Gone(Gone::Ended)), Errno::NETDOWN),
    ];
    for (why, errno) in cases {
        assert_eq!(connect_failed(&why), errno, "{why:?}");
    }
}

const INFO: Info = Info {
    n2: 12,
    t1: 5,
    t2: 2,
    t3: 300,
    idle: 3,
    data_link: DataLink::Connected,
    snd_q: 7,
    sequence: SequenceNumbers { send: 5, receive: 3, acknowledged: 2 },
    paclen: 256,
    window: 4,
};

const INFO_WRITTEN: [u8; 76] = [
    12, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0x2c, 1, 0, 0, 0, 0,
    0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 5, 0, 0, 0, 3, 0, 0, 0, 2, 0,
    0, 0, 5, 0, 0, 0, 0, 1, 0, 0, 4, 0, 0, 0,
];

const INFO_DEPRECATED_WRITTEN: [u8; 52] = [
    12, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0x2c, 1, 0, 0, 0, 0,
    0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0,
];

#[test]
fn siocax25getinfo_and_the_old_number_name_the_present_form_and_the_deprecated_one() {
    assert_eq!(InfoForm::read(0x89ed), Ok(InfoForm::Present));
    assert_eq!(InfoForm::read(0x89e9), Ok(InfoForm::Deprecated));
}

#[test]
fn any_other_request_is_no_info_and_einval() {
    for request in [0x89e0, 0x89e8, 0x89ea, 0x89ec, 0x89ee, 0x5411, 0x8927, 0, u64::MAX] {
        assert_eq!(InfoForm::read(request), Err(Errno::INVAL), "{request:#x}");
    }
}

#[test]
fn ax25_info_struct_is_nineteen_native_unsigned_ints_in_the_order_of_the_kernels_header() {
    assert_eq!(INFO.write(InfoForm::Present), INFO_WRITTEN);
}

#[test]
fn ax25_info_struct_deprecated_is_its_first_thirteen() {
    assert_eq!(INFO.write(InfoForm::Deprecated), INFO_DEPRECATED_WRITTEN);
}

#[test]
fn each_state_of_the_data_link_is_written_as_the_kernel_numbered_it() {
    let cases = [
        (DataLink::Disconnected, [0, 0, 0, 0]),
        (DataLink::AwaitingConnection, [1, 0, 0, 0]),
        (DataLink::Connected, [3, 0, 0, 0]),
    ];
    for (data_link, state) in cases {
        let written = Info { data_link, ..INFO }.write(InfoForm::Present);
        assert_eq!(written[40..44], state, "{data_link:?}");
    }
}

#[test]
fn the_info_of_options_never_set_is_the_kernels_defaults() {
    let expected = Info {
        n2: 10,
        t1: 10,
        t2: 3,
        t3: 300,
        idle: 0,
        data_link: DataLink::AwaitingConnection,
        snd_q: 0,
        sequence: SequenceNumbers::default(),
        paclen: 256,
        window: 2,
    };
    assert_eq!(Info::new(&CircuitOptions::default(), DataLink::AwaitingConnection), expected);
}

#[test]
fn the_info_of_options_set_gives_t1_t2_and_t3_in_seconds_and_idle_in_minutes() {
    let mut values = CircuitOptions::default();
    for (name, int) in
        [(CircuitOptionName::T1, 7), (CircuitOptionName::T2, 2), (CircuitOptionName::T3, 90)]
    {
        values.set(CircuitOption::new(name, int, Version::V2_0).unwrap());
    }
    values.set(CircuitOption::new(CircuitOptionName::Idle, 20, Version::V2_0).unwrap());
    values.set(CircuitOption::new(CircuitOptionName::N2, 15, Version::V2_0).unwrap());
    values.set(CircuitOption::new(CircuitOptionName::Paclen, 128, Version::V2_0).unwrap());
    values.set(CircuitOption::new(CircuitOptionName::Window, 5, Version::V2_0).unwrap());
    let expected = Info {
        n2: 15,
        t1: 7,
        t2: 2,
        t3: 90,
        idle: 20,
        data_link: DataLink::Disconnected,
        snd_q: 0,
        sequence: SequenceNumbers::default(),
        paclen: 128,
        window: 5,
    };
    assert_eq!(Info::new(&values, DataLink::Disconnected), expected);
}

fn any_data_link() -> impl Strategy<Value = DataLink> {
    prop_oneof![
        Just(DataLink::Disconnected),
        Just(DataLink::AwaitingConnection),
        Just(DataLink::Connected)
    ]
}

fn any_info() -> impl Strategy<Value = Info> {
    let figures = (any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>());
    let sequence = any::<(u8, u8, u8)>()
        .prop_map(|(send, receive, acknowledged)| SequenceNumbers { send, receive, acknowledged });
    let sizes = (any::<u32>(), any::<u32>(), any::<u32>());
    (figures, any_data_link(), sizes, sequence).prop_map(
        |((n2, t1, t2, t3, idle), data_link, (snd_q, paclen, window), sequence)| Info {
            n2,
            t1,
            t2,
            t3,
            idle,
            data_link,
            snd_q,
            sequence,
            paclen,
            window,
        },
    )
}

const ADMIN_REQUESTS: [u64; 7] = [0x890b, 0x890c, 0x89e1, 0x89e2, 0x89e3, 0x89e7, 0x89e8];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_deprecated_form_is_the_first_52_octets_of_the_present_one(info in any_info()) {
        let present = info.write(InfoForm::Present);
        prop_assert_eq!(present.len(), 76);
        prop_assert_eq!(info.write(InfoForm::Deprecated), &present[..52]);
    }

    #[test]
    fn any_request_number_is_one_of_the_two_forms_or_einval(request in any::<u64>()) {
        prop_assert_eq!(InfoForm::read(request).is_ok(), [0x89ed, 0x89e9].contains(&request));
    }

    #[test]
    fn any_request_and_argument_are_an_ioctl_of_ours_or_einval(
        request in prop_oneof![any::<u64>(), 0x89e0_u64..0x89f0],
        argument in vec(any::<u8>(), 0..32),
    ) {
        match Ioctl::read(request, &argument) {
            Ok(Ioctl::Info(_)) => prop_assert!([0x89ed, 0x89e9].contains(&request)),
            Ok(Ioctl::Uid(_)) => prop_assert_eq!(request, 0x89e0),
            Ok(Ioctl::Admin(_)) => prop_assert!(ADMIN_REQUESTS.contains(&request)),
            Err(errno) => prop_assert_eq!(errno, Errno::INVAL),
        }
    }
}

#[test]
fn siocax25getuid_asks_for_the_association_of_the_address_its_sockaddr_ax25_names() {
    let given = [&AX25_FAMILY[..], &KZ2X_7, &PADDING, &NO_DIGIS].concat();
    assert_eq!(Ioctl::read(0x89e0, &given), Ok(Ioctl::Uid(id("KZ2X-7"))));
    let of_any_family = [&[0, 0][..], &N0CALL_15, &PADDING, &[1, 0, 0, 0]].concat();
    assert_eq!(Ioctl::read(0x89e0, &of_any_family), Ok(Ioctl::Uid(id("N0CALL-15"))));
}

#[test]
fn siocax25getuid_whose_address_is_no_callsign_or_whose_sockaddr_is_short_is_einval() {
    let no_callsign = [&AX25_FAMILY[..], &[0; 7], &PADDING, &NO_DIGIS].concat();
    assert_eq!(Ioctl::read(0x89e0, &no_callsign), Err(Errno::INVAL));
    let short = [&AX25_FAMILY[..], &KZ2X_7, &PADDING].concat();
    assert_eq!(Ioctl::read(0x89e0, &short), Err(Errno::INVAL));
    assert_eq!(Ioctl::read(0x89e0, &[]), Err(Errno::INVAL));
}

#[test]
fn siocax25adduid_siocax25deluid_and_siocax25nouid_are_the_superusers_whatever_they_carry() {
    let given = associated(KZ2X_7, 4000);
    for argument in [&given[..], &[]] {
        assert_eq!(Ioctl::read(0x89e1, argument), Ok(Ioctl::Admin(AdminName::AddUid)));
        assert_eq!(Ioctl::read(0x89e2, argument), Ok(Ioctl::Admin(AdminName::DeleteUid)));
        assert_eq!(Ioctl::read(0x89e3, argument), Ok(Ioctl::Admin(AdminName::NoUid)));
    }
}

fn associated(call: [u8; 7], uid: u32) -> Vec<u8> {
    [&AX25_FAMILY[..], &call, &PADDING, &uid.to_ne_bytes()].concat()
}

#[test]
fn siocax25adduid_adds_the_address_for_the_uid_where_a_sockaddr_ax25_has_its_digipeater_count() {
    let user = User { uid: Uid::from_raw(4000), id: id("KZ2X-7") };
    let added = Admin::Associations(Change::Add(user));
    assert_eq!(Admin::read(AdminName::AddUid, &associated(KZ2X_7, 4000)), Ok(added));
}

#[test]
fn siocax25adduid_of_uid_minus_1_or_no_callsign_or_a_short_sockaddr_is_einval() {
    let cases = [
        associated(KZ2X_7, u32::MAX),
        associated([0; 7], 4000),
        associated(KZ2X_7, 4000)[..12].to_vec(),
        Vec::new(),
    ];
    for given in cases {
        assert_eq!(Admin::read(AdminName::AddUid, &given), Err(Errno::INVAL), "{given:02x?}");
    }
}

#[test]
fn siocax25deluid_removes_the_address_whatever_uid_it_carries() {
    let removed = Admin::Associations(Change::Remove(id("KZ2X-7")));
    for uid in [0, 4000, u32::MAX] {
        let given = associated(KZ2X_7, uid);
        assert_eq!(Admin::read(AdminName::DeleteUid, &given), Ok(removed.clone()), "{uid}");
    }
    assert_eq!(Admin::read(AdminName::DeleteUid, &[]), Err(Errno::INVAL));
}

#[test]
fn siocax25nouid_of_0_or_1_sets_the_policy_and_any_other_value_is_einval() {
    let policy = |value: i64| Admin::read(AdminName::NoUid, &value.to_ne_bytes());
    assert_eq!(policy(0), Ok(Admin::Associations(Change::Policy(Policy::Allow))));
    assert_eq!(policy(1), Ok(Admin::Associations(Change::Policy(Policy::Block))));
    for value in [2, -1, i64::MIN, i64::MAX, 1 << 32] {
        assert_eq!(policy(value), Err(Errno::INVAL), "{value}");
    }
    assert_eq!(Admin::read(AdminName::NoUid, &[1, 0, 0, 0]), Err(Errno::INVAL));
}

#[test]
fn siocax25getinfo_in_either_form_is_an_ioctl_for_the_info_and_any_other_request_is_einval() {
    assert_eq!(Ioctl::read(0x89ed, &[]), Ok(Ioctl::Info(InfoForm::Present)));
    assert_eq!(Ioctl::read(0x89e9, &[]), Ok(Ioctl::Info(InfoForm::Deprecated)));
    for request in [0x89e4, 0x89ea, 0x89ec, 0x89ee, 0x5411, 0x8927, 0x890d, 0, u64::MAX] {
        assert_eq!(Ioctl::read(request, &[0; 16]), Err(Errno::INVAL), "{request:#x}");
    }
}

const N0CALL: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x00];
const G4KLX: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0x00];
const AX25_SET_RT_IPMODE: i32 = 2;

fn routes(port: [u8; 7], destination: [u8; 7], count: u8, digipeaters: &[[u8; 7]]) -> Vec<u8> {
    let mut octets = [&port[..], &destination, &[count]].concat();
    octets.extend(digipeaters.iter().flatten());
    octets.resize(71, 0);
    octets
}

fn route_option(port: [u8; 7], destination: [u8; 7], command: i32, argument: i32) -> Vec<u8> {
    [&port[..], &destination, &[0, 0], &command.to_le_bytes(), &argument.to_le_bytes()].concat()
}

fn path(hops: &[&str]) -> Path {
    Path::new(hops.iter().map(|hop| id(hop)).collect()).unwrap()
}

#[test]
fn siocaddrt_siocdelrt_and_siocax25optrt_are_the_superusers_whatever_they_carry() {
    assert_eq!(Ioctl::read(0x890b, &[]), Ok(Ioctl::Admin(AdminName::AddRoute)));
    assert_eq!(Ioctl::read(0x890c, &[1, 2]), Ok(Ioctl::Admin(AdminName::DeleteRoute)));
    assert_eq!(Ioctl::read(0x89e7, &[]), Ok(Ioctl::Admin(AdminName::RouteOption)));
}

#[test]
fn an_ax25_routes_struct_added_is_the_ports_address_the_destination_and_its_digipeaters() {
    let given = routes(KZ2X_1, N0CALL, 2, &[G4KLX, KZ2X_7]);
    let route = Route {
        port: id("KZ2X-1"),
        destination: id("N0CALL"),
        digipeaters: path(&["G4KLX", "KZ2X-7"]),
    };
    assert_eq!(Admin::read(AdminName::AddRoute, &given), Ok(Admin::AddRoute(route)));
}

#[test]
fn a_route_added_reads_no_digipeater_past_its_count_and_may_name_eight() {
    let given = routes(KZ2X_1, N0CALL, 0, &[[0; 7]]);
    let route = Route { port: id("KZ2X-1"), destination: id("N0CALL"), digipeaters: path(&[]) };
    assert_eq!(Admin::read(AdminName::AddRoute, &given), Ok(Admin::AddRoute(route)));
    let eight = routes(KZ2X_1, N0CALL, 8, &[G4KLX; 8]);
    let Ok(Admin::AddRoute(route)) = Admin::read(AdminName::AddRoute, &eight) else {
        panic!("eight digipeaters refused");
    };
    assert_eq!(route.digipeaters, path(&["G4KLX"; 8]));
}

#[test]
fn a_route_added_with_more_than_eight_digipeaters_or_an_address_that_is_no_callsign_is_einval() {
    let cases = [
        routes(KZ2X_1, N0CALL, 9, &[G4KLX; 9]),
        routes([0; 7], N0CALL, 0, &[]),
        routes(KZ2X_1, [0; 7], 0, &[]),
        routes(KZ2X_1, N0CALL, 1, &[SPACES]),
        routes(KZ2X_1, N0CALL, 0, &[])[..70].to_vec(),
    ];
    for given in cases {
        assert_eq!(Admin::read(AdminName::AddRoute, &given), Err(Errno::INVAL), "{given:02x?}");
    }
}

#[test]
fn a_route_deleted_is_the_ports_address_and_the_destination_whatever_its_digipeaters() {
    let given = routes(KZ2X_1, N0CALL, 9, &[[0; 7]; 8]);
    let deleted = Admin::DeleteRoute { port: id("KZ2X-1"), destination: id("N0CALL") };
    assert_eq!(Admin::read(AdminName::DeleteRoute, &given), Ok(deleted));
    let no_callsign = routes(KZ2X_1, [0; 7], 0, &[]);
    assert_eq!(Admin::read(AdminName::DeleteRoute, &no_callsign), Err(Errno::INVAL));
}

#[test]
fn siocax25optrt_sets_a_routes_ip_mode_to_the_default_datagrams_or_virtual_circuits() {
    let modes = [(b' ', IpMode::Default), (b'D', IpMode::Datagram), (b'V', IpMode::VirtualCircuit)];
    for (given, mode) in modes {
        let option = route_option(KZ2X_1, N0CALL, AX25_SET_RT_IPMODE, i32::from(given));
        let read = Admin::read(AdminName::RouteOption, &option);
        let expected = Admin::RouteOption { port: id("KZ2X-1"), destination: id("N0CALL"), mode };
        assert_eq!(read, Ok(expected), "{given}");
    }
}

#[test]
fn siocax25optrt_with_another_command_or_mode_is_einval() {
    let cases = [
        route_option(KZ2X_1, N0CALL, 1, i32::from(b' ')),
        route_option(KZ2X_1, N0CALL, AX25_SET_RT_IPMODE, i32::from(b'd')),
        route_option(KZ2X_1, N0CALL, AX25_SET_RT_IPMODE, 0x100 + i32::from(b'D')),
        route_option([0; 7], N0CALL, AX25_SET_RT_IPMODE, i32::from(b' ')),
        route_option(KZ2X_1, N0CALL, AX25_SET_RT_IPMODE, i32::from(b' '))[..23].to_vec(),
    ];
    for given in cases {
        assert_eq!(Admin::read(AdminName::RouteOption, &given), Err(Errno::INVAL), "{given:02x?}");
    }
}

fn any_admin_name() -> impl Strategy<Value = AdminName> {
    prop_oneof![
        Just(AdminName::AddRoute),
        Just(AdminName::DeleteRoute),
        Just(AdminName::RouteOption),
        Just(AdminName::Control),
        Just(AdminName::AddUid),
        Just(AdminName::DeleteUid),
        Just(AdminName::NoUid),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_argument_is_a_request_of_the_superusers_or_einval(
        name in any_admin_name(),
        argument in prop_oneof![
            vec(any::<u8>(), 0..128),
            vec(any::<u8>(), 8..17),
            vec(0x40..0x41u8, 71..72),
            vec(0x40..0x41u8, 104..105),
        ],
    ) {
        if let Err(errno) = Admin::read(name, &argument) {
            prop_assert_eq!(errno, Errno::INVAL);
        }
    }
}

const AX25_KILL: u32 = 99;

fn ctl(command: u32, argument: u64, count: u8, digipeaters: &[[u8; 7]]) -> Vec<u8> {
    let addresses = [&KZ2X_1[..], &KZ2X_7, &N0CALL, &[0; 3]].concat();
    let mut octets =
        [&addresses[..], &command.to_le_bytes(), &[0; 4], &argument.to_le_bytes()].concat();
    octets.push(count);
    octets.extend(digipeaters.iter().flatten());
    octets.resize(104, 0);
    octets
}

fn control(action: Action) -> Admin {
    Admin::Control(Control {
        port: id("KZ2X-1"),
        source: id("KZ2X-7"),
        destination: id("N0CALL"),
        digipeaters: path(&["G4KLX"]),
        action,
    })
}

#[test]
fn siocax25ctlcon_is_the_superusers_whatever_it_carries() {
    assert_eq!(Ioctl::read(0x89e8, &[]), Ok(Ioctl::Admin(AdminName::Control)));
}

#[test]
fn an_ax25_ctl_struct_names_a_circuit_by_its_port_source_destination_and_digipeaters() {
    let killed = Admin::read(AdminName::Control, &ctl(AX25_KILL, u64::MAX, 1, &[G4KLX]));
    assert_eq!(killed, Ok(control(Action::Kill)));
}

#[test]
fn an_ax25_ctl_struct_sets_the_window_timers_retries_idle_timeout_or_paclen() {
    let commands = [
        (1, CircuitOptionName::Window),
        (2, CircuitOptionName::T1),
        (3, CircuitOptionName::N2),
        (4, CircuitOptionName::T3),
        (5, CircuitOptionName::T2),
        (9, CircuitOptionName::Idle),
        (10, CircuitOptionName::Paclen),
    ];
    for (command, name) in commands {
        let read = Admin::read(AdminName::Control, &ctl(command, 40, 1, &[G4KLX]));
        assert_eq!(read, Ok(control(Action::Set { name, value: 40 })), "{command}");
    }
}

#[test]
fn an_ax25_ctl_struct_with_another_command_too_large_a_value_or_more_than_eight_digipeaters_is_einval()
 {
    let cases = [
        ctl(6, 1, 1, &[G4KLX]),
        ctl(7, 1, 1, &[G4KLX]),
        ctl(0, 1, 1, &[G4KLX]),
        ctl(2, u64::from(u32::MAX) + 1, 1, &[G4KLX]),
        ctl(AX25_KILL, 0, 9, &[G4KLX; 9]),
        ctl(AX25_KILL, 0, 1, &[[0; 7]]),
        ctl(AX25_KILL, 0, 1, &[G4KLX])[..103].to_vec(),
    ];
    for given in cases {
        assert_eq!(Admin::read(AdminName::Control, &given), Err(Errno::INVAL), "{given:02x?}");
    }
}
