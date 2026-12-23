// SPDX-License-Identifier: ISC

use std::time::Duration;

use proptest::collection::vec;
use proptest::prelude::*;
use rustix::io::Errno;
use urf::packet::{self, Gone};
use urf::types::rose::testing::rose_address;
use urf::types::station;
use urf::types::station::testing::id;
use urf::wire::calls::{Cause as Failure, Rose};
use urf::wire::rose::{Cleared, Party, Setting, Station};
use urf::wire::{Bounded, Local};

use super::*;
use crate::linux::ax25::Device;
use crate::linux::{Minutes, OptionLength, Seconds};

const ROSE_FAMILY: [u8; 2] = [0x0b, 0x00];
const AX25_FAMILY: [u8; 2] = [0x03, 0x00];
const ROSE0: [u8; 5] = [0x31, 0x00, 0x12, 0x34, 0x56];
const FAR: [u8; 5] = [0x31, 0x00, 0x76, 0x54, 0x32];
const NOT_DIGITS: [u8; 5] = [0x31, 0x00, 0x12, 0x34, 0x5a];
const KZ2X_1: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x02];
const KZ2X_1_WRITTEN: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62];
const G4KLX: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0x00];
const G4KLX_WRITTEN: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0x60];
const N0CALL_7: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x0e];
const N0CALL_7_WRITTEN: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x6e];
const NULL: [u8; 7] = [0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x00];
const NOT_A_CALL: [u8; 7] = [0; 7];
const PADDING: [u8; 2] = [0, 0];

const SIOCRSGCAUSE: u64 = 0x89e0;
const SIOCRSSCAUSE: u64 = 0x89e1;
const SIOCRSSL2CALL: u64 = 0x89e2;
const SIOCRSACCEPT: u64 = 0x89e3;
const SIOCRSCLRRT: u64 = 0x89e4;
const SIOCRSGL2CALL: u64 = 0x89e5;
const SIOCRSGFACILITIES: u64 = 0x89e6;
const TIOCINQ: u64 = 0x541b;

fn short(address: [u8; 5], call: [u8; 7], count: i32, digipeater: [u8; 7]) -> Vec<u8> {
    [&ROSE_FAMILY[..], &address, &call, &PADDING, &count.to_le_bytes(), &digipeater, &[0]].concat()
}

fn full(address: [u8; 5], call: [u8; 7], count: u32, digipeaters: &[[u8; 7]]) -> Vec<u8> {
    let mut octets = [&ROSE_FAMILY[..], &address, &call, &PADDING, &count.to_le_bytes()].concat();
    octets.extend(digipeaters.iter().flatten());
    octets.resize(64, 0);
    octets
}

fn rose(digits: &str) -> Address {
    Address::parse_str(digits).unwrap()
}

fn sockaddr(address: &str, call: Slot, digipeaters: &[Slot]) -> Sockaddr {
    Sockaddr { address: rose(address), call, digipeaters: digipeaters.to_vec() }
}

fn call(id_text: &str) -> Slot {
    Slot::Address(id(id_text))
}

fn seconds(n: u32) -> Seconds {
    Seconds::new(n).unwrap()
}

fn length(n: u32) -> OptionLength {
    OptionLength::new(n).unwrap()
}

fn int(n: u32) -> [u8; 4] {
    n.to_le_bytes()
}

#[test]
fn a_sockaddr_rose_is_28_octets_with_at_most_one_digipeater() {
    let none = short(ROSE0, KZ2X_1, 0, NOT_A_CALL);
    assert_eq!(none.len(), 28);
    assert_eq!(Sockaddr::read(&none), Ok(sockaddr("3100123456", call("KZ2X-1"), &[])));
    let one = short(ROSE0, KZ2X_1, 1, G4KLX);
    let read = Sockaddr::read(&one);
    assert_eq!(read, Ok(sockaddr("3100123456", call("KZ2X-1"), &[call("G4KLX")])));
}

#[test]
fn a_full_sockaddr_rose_is_64_octets_with_up_to_six_digipeaters() {
    let six = [G4KLX, N0CALL_7, G4KLX, N0CALL_7, G4KLX, N0CALL_7];
    let octets = full(FAR, G4KLX, 6, &six);
    assert_eq!(octets.len(), 64);
    let digipeaters = [call("G4KLX"), call("N0CALL-7")].repeat(3);
    assert_eq!(Sockaddr::read(&octets), Ok(sockaddr("3100765432", call("G4KLX"), &digipeaters)));
    let two = full(FAR, G4KLX, 2, &six);
    let read = Sockaddr::read(&two);
    assert_eq!(read, Ok(sockaddr("3100765432", call("G4KLX"), &[call("G4KLX"), call("N0CALL-7")])));
}

#[test]
fn a_sockaddr_of_any_other_length_is_einval() {
    let octets = full(FAR, G4KLX, 0, &[]);
    for length in [0, 2, 14, 16, 27, 29, 63] {
        assert_eq!(Sockaddr::read(&octets[..length]), Err(Errno::INVAL), "{length}");
    }
    let mut long = octets.clone();
    long.push(0);
    assert_eq!(Sockaddr::read(&long), Err(Errno::INVAL));
}

#[test]
fn a_sockaddr_of_another_family_is_einval() {
    let mut octets = short(ROSE0, KZ2X_1, 0, NOT_A_CALL);
    octets[..2].copy_from_slice(&AX25_FAMILY);
    assert_eq!(Sockaddr::read(&octets), Err(Errno::INVAL));
}

#[test]
fn a_short_sockaddr_counting_more_than_one_digipeater_is_einval() {
    assert_eq!(Sockaddr::read(&short(ROSE0, KZ2X_1, 2, G4KLX)), Err(Errno::INVAL));
    assert_eq!(Sockaddr::read(&short(ROSE0, KZ2X_1, -1, G4KLX)), Err(Errno::INVAL));
}

#[test]
fn a_full_sockaddr_counting_more_than_six_digipeaters_is_einval() {
    assert_eq!(Sockaddr::read(&full(FAR, G4KLX, 7, &[G4KLX; 6])), Err(Errno::INVAL));
    assert_eq!(Sockaddr::read(&full(FAR, G4KLX, u32::MAX, &[G4KLX; 6])), Err(Errno::INVAL));
}

#[test]
fn the_null_callsign_is_told_apart_from_a_callsign() {
    let read = Sockaddr::read(&short(ROSE0, NULL, 0, NOT_A_CALL));
    assert_eq!(read, Ok(sockaddr("3100123456", Slot::Null, &[])));
    let read = Sockaddr::read(&full(FAR, G4KLX, 1, &[NULL]));
    assert_eq!(read, Ok(sockaddr("3100765432", call("G4KLX"), &[Slot::Null])));
}

#[test]
fn an_address_that_is_not_ten_digits_or_a_callsign_that_is_none_is_einval() {
    assert_eq!(Sockaddr::read(&short(NOT_DIGITS, KZ2X_1, 0, NOT_A_CALL)), Err(Errno::INVAL));
    assert_eq!(Sockaddr::read(&short(ROSE0, NOT_A_CALL, 0, NOT_A_CALL)), Err(Errno::INVAL));
    assert_eq!(Sockaddr::read(&full(FAR, G4KLX, 1, &[NOT_A_CALL])), Err(Errno::INVAL));
}

#[test]
fn a_digipeater_beyond_the_count_is_not_read() {
    let read = Sockaddr::read(&full(FAR, G4KLX, 1, &[N0CALL_7, NOT_A_CALL]));
    assert_eq!(read, Ok(sockaddr("3100765432", call("G4KLX"), &[call("N0CALL-7")])));
    let read = Sockaddr::read(&short(ROSE0, KZ2X_1, 0, NOT_A_CALL));
    assert_eq!(read, Ok(sockaddr("3100123456", call("KZ2X-1"), &[])));
}

#[test]
fn a_sockaddr_is_written_in_the_full_form() {
    let written =
        sockaddr("3100123456", call("KZ2X-1"), &[call("G4KLX"), call("N0CALL-7")]).write();
    let expected = [
        &ROSE_FAMILY[..],
        &ROSE0,
        &KZ2X_1_WRITTEN,
        &PADDING,
        &int(2),
        &G4KLX_WRITTEN,
        &N0CALL_7_WRITTEN,
        &[0; 30],
    ]
    .concat();
    assert_eq!(written, expected);
}

#[test]
fn the_null_callsign_is_written_as_spaces() {
    let written = sockaddr("3100123456", Slot::Null, &[]).write();
    let expected = [&ROSE_FAMILY[..], &ROSE0, &NULL, &PADDING, &int(0), &[0; 44]].concat();
    assert_eq!(written, expected);
}

#[test]
fn an_unbound_sockets_name_is_the_full_form_with_nothing_in_it() {
    let expected = [&ROSE_FAMILY[..], &[0; 62]].concat();
    assert_eq!(unbound_name(), &expected[..]);
}

#[test]
fn a_peer_is_its_station_and_the_path_the_call_came_by() {
    let station = Station { address: rose("3100765432"), ax25: id("G4KLX") };
    let peer = Sockaddr::new(station.into(), [id("N0CALL-7")]);
    assert_eq!(peer, sockaddr("3100765432", call("G4KLX"), &[call("N0CALL-7")]));
}

#[test]
fn a_name_without_digipeaters_is_its_station() {
    let station = Station { address: rose("3100123456"), ax25: id("KZ2X-1") };
    assert_eq!(Sockaddr::new(station.into(), []), sockaddr("3100123456", call("KZ2X-1"), &[]));
}

#[test]
fn a_party_without_a_callsign_is_named_with_the_null_callsign() {
    let party = Party { address: rose("3100765432"), ax25: None };
    let null = sockaddr("3100765432", Slot::Null, &[call("N0CALL-7")]);
    assert_eq!(Sockaddr::new(party, [id("N0CALL-7")]), null);
    assert_eq!(Sockaddr::new(party, []), sockaddr("3100765432", Slot::Null, &[]));
}

#[test]
fn a_sockaddr_names_its_station_when_its_callsign_is_one() {
    let named = sockaddr("3100123456", call("KZ2X-1"), &[call("G4KLX")]);
    let station = Station { address: rose("3100123456"), ax25: id("KZ2X-1") };
    assert_eq!(named.station(), Some(station));
    assert_eq!(sockaddr("3100123456", Slot::Null, &[]).station(), None);
}

#[test]
fn the_callsign_may_be_replaced_by_an_association() {
    let given = sockaddr("3100123456", call("KZ2X-1"), &[call("G4KLX")]);
    let associated = sockaddr("3100123456", call("N0CALL-7"), &[call("G4KLX")]);
    assert_eq!(given.with_call(id("N0CALL-7")), associated);
}

#[test]
fn the_path_is_the_digipeaters_and_the_null_callsign_among_them_is_einval() {
    let path = sockaddr("3100765432", call("G4KLX"), &[call("N0CALL-7")]).path();
    assert_eq!(path, Ok(Via::new(vec![id("N0CALL-7")]).unwrap()));
    let path = sockaddr("3100765432", call("G4KLX"), &[call("N0CALL-7"), Slot::Null]).path();
    assert_eq!(path, Err(Errno::INVAL));
}

#[test]
fn the_called_callsign_is_none_for_the_null_callsign() {
    assert_eq!(sockaddr("3100765432", call("G4KLX"), &[]).called(), Some(id("G4KLX")));
    assert_eq!(sockaddr("3100765432", Slot::Null, &[]).called(), None);
}

#[test]
fn the_options_are_numbered_as_the_kernels_header_numbers_them() {
    let cases = [
        (1, SockoptName::Defer),
        (2, SockoptName::T1),
        (3, SockoptName::T2),
        (4, SockoptName::T3),
        (5, SockoptName::Idle),
        (6, SockoptName::Qbitincl),
        (7, SockoptName::Holdback),
    ];
    for (number, name) in cases {
        assert_eq!(SockoptName::read(number), Ok(name), "{number}");
    }
    for number in [0, 8, 25, -1] {
        assert_eq!(SockoptName::read(number), Err(Errno::NOPROTOOPT), "{number}");
    }
}

#[test]
fn the_timers_and_the_holdback_take_any_number_of_seconds_from_1() {
    type Timed = fn(Seconds) -> CircuitOption;
    let cases: [(i32, Timed); 4] = [
        (2, CircuitOption::T1),
        (3, CircuitOption::T2),
        (4, CircuitOption::T3),
        (7, CircuitOption::Holdback),
    ];
    for (number, option) in cases {
        for n in [1, 60, 3_601, u32::MAX] {
            let read = Sockopt::read(number, &int(n));
            assert_eq!(read, Ok(Sockopt::Circuit(option(seconds(n)))), "{number}");
        }
        assert_eq!(Sockopt::read(number, &int(0)), Err(Errno::INVAL), "{number}");
    }
}

#[test]
fn the_idle_timeout_takes_any_number_of_minutes_and_0_is_none() {
    for n in [0, 1, 1_441, u32::MAX] {
        let read = Sockopt::read(5, &int(n));
        assert_eq!(read, Ok(Sockopt::Circuit(CircuitOption::Idle(Minutes(n)))), "{n}");
    }
}

#[test]
fn defer_and_qbitincl_are_on_for_any_number_but_0() {
    assert_eq!(Sockopt::read(1, &int(0)), Ok(Sockopt::Defer(Defer::Off)));
    assert_eq!(Sockopt::read(1, &int(1)), Ok(Sockopt::Defer(Defer::On)));
    assert_eq!(Sockopt::read(1, &int(0x8000_0000)), Ok(Sockopt::Defer(Defer::On)));
    assert_eq!(Sockopt::read(6, &int(0)), Ok(Sockopt::Qbitincl(Qbitincl::Off)));
    assert_eq!(Sockopt::read(6, &int(7)), Ok(Sockopt::Qbitincl(Qbitincl::On)));
}

#[test]
fn an_option_reads_its_first_four_octets_and_fewer_are_einval_before_its_number_is_known() {
    let value = [int(30), int(7)].concat();
    assert_eq!(Sockopt::read(2, &value), Ok(Sockopt::Circuit(CircuitOption::T1(seconds(30)))));
    assert_eq!(Sockopt::read(2, &[30, 0, 0]), Err(Errno::INVAL));
    assert_eq!(Sockopt::read(8, &[30, 0, 0]), Err(Errno::INVAL));
    assert_eq!(Sockopt::read(8, &int(30)), Err(Errno::NOPROTOOPT));
}

#[test]
fn an_option_is_written_as_an_int_cut_to_the_length_asked() {
    let t1 = Sockopt::Circuit(CircuitOption::T1(seconds(0x0102_0304)));
    assert_eq!(t1.write(length(16)), [0x04, 0x03, 0x02, 0x01]);
    assert_eq!(t1.write(length(4)), [0x04, 0x03, 0x02, 0x01]);
    assert_eq!(t1.write(length(2)), [0x04, 0x03]);
    assert_eq!(t1.write(length(0)), Vec::<u8>::new());
    assert_eq!(Sockopt::Circuit(CircuitOption::T2(seconds(60))).write(length(4)), [60, 0, 0, 0]);
    assert_eq!(Sockopt::Circuit(CircuitOption::T3(seconds(90))).write(length(4)), [90, 0, 0, 0]);
    assert_eq!(Sockopt::Circuit(CircuitOption::Idle(Minutes(9))).write(length(4)), [9, 0, 0, 0]);
    assert_eq!(
        Sockopt::Circuit(CircuitOption::Holdback(seconds(10))).write(length(4)),
        [10, 0, 0, 0]
    );
    assert_eq!(Sockopt::Defer(Defer::On).write(length(4)), [1, 0, 0, 0]);
    assert_eq!(Sockopt::Defer(Defer::Off).write(length(4)), [0, 0, 0, 0]);
    assert_eq!(Sockopt::Qbitincl(Qbitincl::On).write(length(4)), [1, 0, 0, 0]);
}

#[test]
fn an_option_never_set_is_the_kernels_default() {
    let cases = [
        (SockoptName::Defer, Sockopt::Defer(Defer::Off)),
        (SockoptName::T1, Sockopt::Circuit(CircuitOption::T1(seconds(200)))),
        (SockoptName::T2, Sockopt::Circuit(CircuitOption::T2(seconds(180)))),
        (SockoptName::T3, Sockopt::Circuit(CircuitOption::T3(seconds(180)))),
        (SockoptName::Idle, Sockopt::Circuit(CircuitOption::Idle(Minutes(0)))),
        (SockoptName::Qbitincl, Sockopt::Qbitincl(Qbitincl::Off)),
        (SockoptName::Holdback, Sockopt::Circuit(CircuitOption::Holdback(seconds(5)))),
    ];
    for (name, default) in cases {
        assert_eq!(Sockopt::default_of(name), default, "{name:?}");
    }
}

#[test]
fn each_option_is_named_by_its_number() {
    let cases = [
        (Sockopt::Defer(Defer::On), SockoptName::Defer),
        (Sockopt::Circuit(CircuitOption::T1(seconds(1))), SockoptName::T1),
        (Sockopt::Circuit(CircuitOption::T2(seconds(1))), SockoptName::T2),
        (Sockopt::Circuit(CircuitOption::T3(seconds(1))), SockoptName::T3),
        (Sockopt::Circuit(CircuitOption::Idle(Minutes(1))), SockoptName::Idle),
        (Sockopt::Qbitincl(Qbitincl::On), SockoptName::Qbitincl),
        (Sockopt::Circuit(CircuitOption::Holdback(seconds(1))), SockoptName::Holdback),
    ];
    for (option, name) in cases {
        assert_eq!(option.name(), name, "{option:?}");
    }
}

#[test]
fn t1_t2_t3_the_idle_timeout_and_the_holdback_are_the_circuits() {
    let cases = [
        (CircuitOption::T1(seconds(30)), Setting::T1(Duration::from_secs(30))),
        (CircuitOption::T2(seconds(60)), Setting::T2(Duration::from_secs(60))),
        (CircuitOption::T3(seconds(90)), Setting::T3(Duration::from_secs(90))),
        (CircuitOption::Idle(Minutes(0)), Setting::Idle(None)),
        (CircuitOption::Idle(Minutes(5)), Setting::Idle(Some(Duration::from_secs(300)))),
        (CircuitOption::Holdback(seconds(10)), Setting::HoldBack(Duration::from_secs(10))),
    ];
    for (circuit, setting) in cases {
        assert_eq!(Setting::from(circuit), setting, "{circuit:?}");
    }
}

#[test]
fn a_timer_or_a_holdback_longer_than_an_hour_is_given_to_packetd_as_an_hour() {
    for (asked, given) in [(3_599, 3_599), (3_600, 3_600), (3_601, 3_600), (u32::MAX, 3_600)] {
        let given = Duration::from_secs(given);
        assert_eq!(Setting::from(CircuitOption::T1(seconds(asked))), Setting::T1(given));
        assert_eq!(Setting::from(CircuitOption::T2(seconds(asked))), Setting::T2(given));
        assert_eq!(Setting::from(CircuitOption::T3(seconds(asked))), Setting::T3(given));
        assert_eq!(
            Setting::from(CircuitOption::Holdback(seconds(asked))),
            Setting::HoldBack(given)
        );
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
        assert_eq!(Setting::from(CircuitOption::Idle(Minutes(asked))), given, "{asked}");
    }
}

#[test]
fn the_ioctls_are_numbered_from_siocprotoprivate_as_the_kernels_header_numbers_them() {
    assert_eq!(Ioctl::read(SIOCRSGCAUSE, &[]), Ok(Ioctl::GetCause));
    let set = Ioctl::read(SIOCRSSCAUSE, &[0x05, 0x78]);
    assert_eq!(set, Ok(Ioctl::SetCause(Cause { cause: 0x05, diagnostic: 0x78 })));
    let set = Ioctl::read(SIOCRSSL2CALL, &KZ2X_1);
    assert_eq!(set, Ok(Ioctl::SetL2Call(Slot::Address(id("KZ2X-1")))));
    assert_eq!(Ioctl::read(SIOCRSACCEPT, &[]), Ok(Ioctl::Accept));
    assert_eq!(Ioctl::read(SIOCRSGL2CALL, &[]), Ok(Ioctl::GetL2Call));
}

#[test]
fn siocaddrt_siocdelrt_and_siocrsclrrt_are_the_superusers_whatever_they_carry() {
    assert_eq!(Ioctl::read(0x890b, &[]), Ok(Ioctl::Admin(AdminName::AddRoute)));
    assert_eq!(Ioctl::read(0x890c, &[1]), Ok(Ioctl::Admin(AdminName::DeleteRoute)));
    assert_eq!(Ioctl::read(SIOCRSCLRRT, &[]), Ok(Ioctl::Admin(AdminName::ClearRoutes)));
}

#[test]
fn siocrsgfacilities_and_any_other_request_are_einval() {
    let others = [SIOCRSGFACILITIES, TIOCINQ, 0x890d, 0];
    assert_eq!(others.map(|request| Ioctl::read(request, &[])), [Err(Errno::INVAL); 4]);
}

#[test]
fn siocrssl2call_reads_the_null_callsign_and_refuses_what_is_no_callsign_with_einval() {
    assert_eq!(Ioctl::read(SIOCRSSL2CALL, &NULL), Ok(Ioctl::SetL2Call(Slot::Null)));
    assert_eq!(Ioctl::read(SIOCRSSL2CALL, &NOT_A_CALL), Err(Errno::INVAL));
    assert_eq!(Ioctl::read(SIOCRSSL2CALL, &KZ2X_1[..6]), Err(Errno::INVAL));
}

#[test]
fn siocrsscause_takes_two_octets_and_any_other_count_is_einval() {
    assert_eq!(Ioctl::read(SIOCRSSCAUSE, &[0x05]), Err(Errno::INVAL));
    assert_eq!(Ioctl::read(SIOCRSSCAUSE, &[0x05, 0x78, 0x00]), Err(Errno::INVAL));
}

#[test]
fn a_rose_cause_struct_is_the_cause_and_then_the_diagnostic() {
    assert_eq!(cause_struct(Cause { cause: 0x0d, diagnostic: 0x43 }), [0x0d, 0x43]);
    assert_eq!(cause_struct(Cause { cause: 0, diagnostic: 0 }), [0, 0]);
}

#[test]
fn the_stations_rose_callsign_is_written_as_an_ax25_address_and_none_is_seven_zeros() {
    assert_eq!(l2call(Some(id("KZ2X-1"))), KZ2X_1_WRITTEN);
    assert_eq!(l2call(None), [0; 7]);
}

fn cleared(cause: u8, local: bool) -> packet::NotConnected<Rose> {
    let cause = Cause { cause, diagnostic: 0 };
    packet::NotConnected::Failed(Failure::Protocol(Cleared { cause, local, failed_at: None }))
}

fn failed_here(reason: Local) -> packet::NotConnected<Rose> {
    packet::NotConnected::Failed(Failure::Local(reason))
}

#[test]
fn a_call_that_fails_is_the_errno_the_kernels_rose_gave() {
    assert_eq!(connect_failed(&cleared(0x0d, false)), Errno::CONNREFUSED);
    assert_eq!(connect_failed(&cleared(0x05, true)), Errno::CONNREFUSED);
    assert_eq!(connect_failed(&failed_here(Local::NoRoute)), Errno::NETUNREACH);
    assert_eq!(connect_failed(&failed_here(Local::NoRoom)), Errno::NETUNREACH);
    assert_eq!(connect_failed(&failed_here(Local::PortDown)), Errno::NETUNREACH);
    assert_eq!(connect_failed(&failed_here(Local::Unanswered)), Errno::TIMEDOUT);
    assert_eq!(connect_failed(&failed_here(Local::Aborted)), Errno::CONNABORTED);
    let gone = packet::NotConnected::Error(packet::Error::Gone(Gone::Ended));
    assert_eq!(connect_failed(&gone), Errno::NETDOWN);
}

fn any_callsign() -> impl Strategy<Value = Slot> {
    proptest::option::of(any::<station::Id>()).prop_map(|id| id.map_or(Slot::Null, Slot::Address))
}

fn any_sockaddr() -> impl Strategy<Value = Sockaddr> {
    (rose_address(), any_callsign(), vec(any_callsign(), 0..=6))
        .prop_map(|(address, call, digipeaters)| Sockaddr { address, call, digipeaters })
}

fn any_numbered_option() -> impl Strategy<Value = (i32, Sockopt)> {
    prop_oneof![
        prop_oneof![Just(Defer::Off), Just(Defer::On)].prop_map(|defer| (1, Sockopt::Defer(defer))),
        (1..=u32::MAX).prop_map(|n| (2, Sockopt::Circuit(CircuitOption::T1(seconds(n))))),
        (1..=u32::MAX).prop_map(|n| (3, Sockopt::Circuit(CircuitOption::T2(seconds(n))))),
        (1..=u32::MAX).prop_map(|n| (4, Sockopt::Circuit(CircuitOption::T3(seconds(n))))),
        any::<u32>().prop_map(|n| (5, Sockopt::Circuit(CircuitOption::Idle(Minutes(n))))),
        prop_oneof![Just(Qbitincl::Off), Just(Qbitincl::On)]
            .prop_map(|qbitincl| (6, Sockopt::Qbitincl(qbitincl))),
        (1..=u32::MAX).prop_map(|n| (7, Sockopt::Circuit(CircuitOption::Holdback(seconds(n))))),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_cause_reads_back_as_written(cause in any::<u8>(), diagnostic in any::<u8>()) {
        let cause = Cause { cause, diagnostic };
        prop_assert_eq!(Ioctl::read(SIOCRSSCAUSE, &cause_struct(cause)), Ok(Ioctl::SetCause(cause)));
    }

    #[test]
    fn any_request_and_argument_are_an_ioctl_or_einval(
        request in prop_oneof![0x89e0..0x89e8u64, any::<u64>()],
        argument in vec(any::<u8>(), 0..10),
    ) {
        if let Err(errno) = Ioctl::read(request, &argument) {
            prop_assert_eq!(errno, Errno::INVAL);
        }
    }

    #[test]
    fn a_sockaddr_reads_back_as_written(sockaddr in any_sockaddr()) {
        prop_assert_eq!(Sockaddr::read(&sockaddr.write()), Ok(sockaddr));
    }

    #[test]
    fn any_octets_are_a_sockaddr_or_einval(octets in vec(any::<u8>(), 0..70)) {
        match Sockaddr::read(&octets) {
            Ok(_) => prop_assert!(octets.len() == 28 || octets.len() == 64),
            Err(errno) => prop_assert_eq!(errno, Errno::INVAL),
        }
    }

    #[test]
    fn an_option_reads_back_as_written((number, option) in any_numbered_option()) {
        let mut value = option.write(length(16));
        value.resize(16, 0);
        prop_assert_eq!(Sockopt::read(number, &value), Ok(option));
        prop_assert_eq!(SockoptName::read(number), Ok(option.name()));
    }

    #[test]
    fn any_option_number_and_value_are_an_option_einval_or_enoprotoopt(
        number in prop_oneof![-2..10i32, any::<i32>()],
        value in vec(any::<u8>(), 0..20),
    ) {
        match Sockopt::read(number, &value) {
            Ok(_) => prop_assert!(value.len() >= 4),
            Err(errno) => prop_assert!([Errno::INVAL, Errno::NOPROTOOPT].contains(&errno)),
        }
    }
}

fn rose_route(
    address: [u8; 5],
    mask: u16,
    neighbor: [u8; 7],
    device: &[u8],
    digipeaters: (u8, &[[u8; 7]]),
) -> Vec<u8> {
    let mut named = [0; 16];
    named[..device.len()].copy_from_slice(device);
    let (count, digipeaters) = digipeaters;
    let mut octets =
        [&address[..], &[0], &mask.to_le_bytes(), &neighbor, &named, &[count]].concat();
    octets.extend(digipeaters.iter().flatten());
    octets.resize(88, 0);
    octets
}

fn route_to_far(digits: u32) -> Route {
    Route {
        address: Address::from_bytes(FAR).unwrap(),
        digits: Bounded::new(digits).unwrap(),
        neighbor: id("G4KLX"),
        device: Device::new(b"ax0"),
    }
}

#[test]
fn a_rose_route_added_is_the_address_its_digits_the_neighbor_its_device_and_digipeaters() {
    let given = rose_route(FAR, 10, G4KLX, b"ax0", (1, &[N0CALL_7]));
    let added = Admin::AddRoute {
        route: route_to_far(10),
        digipeaters: urf::wire::ax25::Path::new(vec![id("N0CALL-7")]).unwrap(),
    };
    assert_eq!(Admin::read(AdminName::AddRoute, &given), Ok(added));
    let given = rose_route(FAR, 0, G4KLX, b"ax0", (0, &[NOT_A_CALL]));
    let none = urf::wire::ax25::Path::new(Vec::new()).unwrap();
    let added = Admin::AddRoute { route: route_to_far(0), digipeaters: none };
    assert_eq!(Admin::read(AdminName::AddRoute, &given), Ok(added));
}

#[test]
fn a_rose_route_deleted_is_read_whatever_its_digipeaters() {
    let given = rose_route(FAR, 4, G4KLX, b"ax0", (9, &[NOT_A_CALL; 8]));
    assert_eq!(
        Admin::read(AdminName::DeleteRoute, &given),
        Ok(Admin::DeleteRoute(route_to_far(4)))
    );
}

#[test]
fn a_rose_route_of_more_than_ten_digits_eight_digipeaters_or_no_address_or_callsign_is_einval() {
    let cases = [
        rose_route(FAR, 11, G4KLX, b"ax0", (0, &[])),
        rose_route(FAR, 10, G4KLX, b"ax0", (9, &[G4KLX; 9])),
        rose_route(NOT_DIGITS, 10, G4KLX, b"ax0", (0, &[])),
        rose_route(FAR, 10, NOT_A_CALL, b"ax0", (0, &[])),
        rose_route(FAR, 10, G4KLX, b"ax0", (1, &[NOT_A_CALL])),
        rose_route(FAR, 10, G4KLX, b"ax0", (0, &[]))[..87].to_vec(),
    ];
    for given in cases {
        assert_eq!(Admin::read(AdminName::AddRoute, &given), Err(Errno::INVAL), "{given:02x?}");
    }
    let too_many_digits = rose_route(FAR, 11, G4KLX, b"ax0", (0, &[]));
    assert_eq!(Admin::read(AdminName::DeleteRoute, &too_many_digits), Err(Errno::INVAL));
}

#[test]
fn siocrsclrrt_carries_nothing() {
    assert_eq!(Admin::read(AdminName::ClearRoutes, &[]), Ok(Admin::ClearRoutes));
}

fn any_admin_name() -> impl Strategy<Value = AdminName> {
    prop_oneof![
        Just(AdminName::AddRoute),
        Just(AdminName::DeleteRoute),
        Just(AdminName::ClearRoutes),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_argument_is_a_request_of_the_superusers_or_einval(
        name in any_admin_name(),
        argument in vec(any::<u8>(), 0..100),
    ) {
        if let Err(errno) = Admin::read(name, &argument) {
            prop_assert_eq!(errno, Errno::INVAL);
        }
    }
}

#[test]
fn a_rose_route_reads_its_device_to_the_first_nul_and_no_digipeater_past_its_count() {
    let mut given = rose_route(FAR, 10, G4KLX, b"ax0", (0, &[]));
    given[19..31].fill(0xa5);
    given[32..].fill(0x5a);
    let none = urf::wire::ax25::Path::new(Vec::new()).unwrap();
    let added = Admin::AddRoute { route: route_to_far(10), digipeaters: none };
    assert_eq!(Admin::read(AdminName::AddRoute, &given), Ok(added));
    assert_eq!(
        Admin::read(AdminName::DeleteRoute, &given),
        Ok(Admin::DeleteRoute(route_to_far(10)))
    );
}
