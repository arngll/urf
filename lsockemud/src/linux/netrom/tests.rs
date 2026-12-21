// SPDX-License-Identifier: ISC

use std::time::Duration;

use packet_api::v1::ErrorReason;
use proptest::collection::vec;
use proptest::prelude::*;
use rustix::io::Errno;
use urf::packet::{self, Gone};
use urf::types::station::testing::{any_id, id};
use urf::wire::calls::Cause;
use urf::wire::netrom::{NotConnected, Setting};
use urf::wire::{Bounded, Local, status};

use super::*;
use crate::linux::{Minutes, Seconds, SocketLength};
use crate::testing::sockaddr_netrom as full;

const NETROM_FAMILY: [u8; 2] = [0x06, 0x00];
const AX25_FAMILY: [u8; 2] = [0x03, 0x00];
const PADDING: [u8; 3] = [0, 0, 0];
const NO_DIGIS: [u8; 4] = [0, 0, 0, 0];
const ONE_DIGI: [u8; 4] = [1, 0, 0, 0];
const KZ2X_2: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x04];
const KZ2X_2_WRITTEN: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x64];
const G4KLX: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0x00];
const G4KLX_WRITTEN: [u8; 7] = [0x8e, 0x68, 0x96, 0x98, 0xb0, 0x40, 0x60];
const N0CALL_7: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x0e];
const N0CALL_7_WRITTEN: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x6e];
const NOT_A_CALL: [u8; 7] = [0, 0, 0, 0, 0, 0, 0];

fn short(call: [u8; 7]) -> Vec<u8> {
    [&NETROM_FAMILY[..], &call, &PADDING, &NO_DIGIS].concat()
}

fn seconds(n: u32) -> Seconds {
    Seconds::new(n).unwrap()
}

fn length(n: u32) -> SocketLength {
    SocketLength::new(n).unwrap()
}

fn int(n: u32) -> [u8; 4] {
    n.to_le_bytes()
}

#[test]
fn bind_reads_the_interfaces_address_from_sixteen_octets_with_no_user() {
    let read = Sockaddr::read(&short(KZ2X_2));
    assert_eq!(read, Ok(Sockaddr { call: id("KZ2X-2"), digipeater: None }));
}

#[test]
fn bind_reads_the_user_from_the_first_digipeater_when_there_is_exactly_one() {
    let read = Sockaddr::read(&full(KZ2X_2, 1, &[G4KLX]));
    assert_eq!(read, Ok(Sockaddr { call: id("KZ2X-2"), digipeater: Some(id("G4KLX")) }));
}

#[test]
fn bind_reads_no_user_when_the_count_of_digipeaters_is_not_one() {
    let none = Sockaddr { call: id("KZ2X-2"), digipeater: None };
    assert_eq!(Sockaddr::read(&full(KZ2X_2, 0, &[G4KLX])), Ok(none));
    assert_eq!(Sockaddr::read(&full(KZ2X_2, 2, &[G4KLX, N0CALL_7])), Ok(none));
    assert_eq!(Sockaddr::read(&full(KZ2X_2, 8, &[NOT_A_CALL; 8])), Ok(none));
}

#[test]
fn bind_takes_any_length_from_16_to_72_that_holds_the_digipeaters_counted() {
    let with_one = full(KZ2X_2, 1, &[G4KLX]);
    let user = Ok(Sockaddr { call: id("KZ2X-2"), digipeater: Some(id("G4KLX")) });
    assert_eq!(Sockaddr::read(&with_one[..23]), user);
    assert_eq!(Sockaddr::read(&with_one[..22]), Err(Errno::INVAL));
    assert_eq!(Sockaddr::read(&with_one[..16]), Err(Errno::INVAL));
    let none = Ok(Sockaddr { call: id("KZ2X-2"), digipeater: None });
    assert_eq!(Sockaddr::read(&full(KZ2X_2, 0, &[])[..40]), none);
}

#[test]
fn bind_refuses_a_length_outside_16_to_72_or_a_count_that_does_not_fit() {
    let sockaddr = full(KZ2X_2, 0, &[]);
    for length in [0, 2, 15] {
        assert_eq!(Sockaddr::read(&sockaddr[..length]), Err(Errno::INVAL), "{length}");
    }
    let mut long = sockaddr.clone();
    long.push(0);
    assert_eq!(Sockaddr::read(&long), Err(Errno::INVAL));
    assert_eq!(Sockaddr::read(&full(KZ2X_2, 9, &[G4KLX; 8])), Err(Errno::INVAL));
    assert_eq!(Sockaddr::read(&full(KZ2X_2, -1, &[G4KLX])), Err(Errno::INVAL));
}

#[test]
fn bind_refuses_another_family() {
    let mut sockaddr = short(KZ2X_2);
    sockaddr[..2].copy_from_slice(&AX25_FAMILY);
    assert_eq!(Sockaddr::read(&sockaddr), Err(Errno::INVAL));
}

#[test]
fn bind_refuses_seven_octets_that_are_no_address_where_it_reads_one() {
    assert_eq!(Sockaddr::read(&short(NOT_A_CALL)), Err(Errno::INVAL));
    assert_eq!(Sockaddr::read(&full(KZ2X_2, 1, &[NOT_A_CALL])), Err(Errno::INVAL));
}

#[test]
fn connect_reads_the_node_called_from_16_or_72_octets_whatever_the_digipeaters() {
    assert_eq!(Sockaddr::called(&short(G4KLX)), Ok(id("G4KLX")));
    assert_eq!(Sockaddr::called(&full(N0CALL_7, 0, &[])), Ok(id("N0CALL-7")));
    assert_eq!(Sockaddr::called(&full(N0CALL_7, 3, &[NOT_A_CALL])), Ok(id("N0CALL-7")));
    assert_eq!(Sockaddr::called(&full(N0CALL_7, -5, &[])), Ok(id("N0CALL-7")));
}

#[test]
fn connect_refuses_any_other_length_another_family_or_a_call_that_is_no_address() {
    let sockaddr = full(G4KLX, 0, &[]);
    for length in [0, 15, 17, 58, 71] {
        assert_eq!(Sockaddr::called(&sockaddr[..length]), Err(Errno::INVAL), "{length}");
    }
    let mut long = sockaddr.clone();
    long.push(0);
    assert_eq!(Sockaddr::called(&long), Err(Errno::INVAL));
    let mut ax25 = short(G4KLX);
    ax25[..2].copy_from_slice(&AX25_FAMILY);
    assert_eq!(Sockaddr::called(&ax25), Err(Errno::INVAL));
    assert_eq!(Sockaddr::called(&short(NOT_A_CALL)), Err(Errno::INVAL));
}

#[test]
fn a_sockets_own_name_is_its_interfaces_address_in_16_octets() {
    let expected = [&NETROM_FAMILY[..], &KZ2X_2_WRITTEN, &PADDING, &NO_DIGIS].concat();
    assert_eq!(Sockaddr::name(id("KZ2X-2")).write(), expected);
}

#[test]
fn an_unbound_sockets_own_name_is_16_octets_with_no_address() {
    let expected = [&NETROM_FAMILY[..], &[0; 7], &PADDING, &NO_DIGIS].concat();
    assert_eq!(unbound_name(), &expected[..]);
}

#[test]
fn a_peers_name_is_the_user_with_the_node_in_the_first_of_eight_digipeaters() {
    let written = Sockaddr::peer(id("N0CALL-7"), id("G4KLX")).write();
    let expected =
        [&NETROM_FAMILY[..], &N0CALL_7_WRITTEN, &PADDING, &ONE_DIGI, &G4KLX_WRITTEN, &[0; 49]]
            .concat();
    assert_eq!(written, expected);
}

#[test]
fn the_options_are_numbered_as_the_kernels_header_numbers_them() {
    assert_eq!(SockoptName::read(1), Ok(SockoptName::T1));
    assert_eq!(SockoptName::read(2), Ok(SockoptName::T2));
    assert_eq!(SockoptName::read(3), Ok(SockoptName::N2));
    assert_eq!(SockoptName::read(6), Ok(SockoptName::T4));
    assert_eq!(SockoptName::read(7), Ok(SockoptName::Idle));
    for number in [0, 4, 5, 8, 25, -1] {
        assert_eq!(SockoptName::read(number), Err(Errno::NOPROTOOPT), "{number}");
    }
}

#[test]
fn the_timers_take_any_number_of_seconds_from_1() {
    assert_eq!(Sockopt::read(1, &int(1)), Ok(Sockopt::Circuit(Circuit::T1(seconds(1)))));
    let most = Sockopt::read(1, &int(u32::MAX));
    assert_eq!(most, Ok(Sockopt::Circuit(Circuit::T1(seconds(u32::MAX)))));
    assert_eq!(Sockopt::read(2, &int(5)), Ok(Sockopt::T2(seconds(5))));
    assert_eq!(Sockopt::read(6, &int(180)), Ok(Sockopt::Circuit(Circuit::T4(seconds(180)))));
    for number in [1, 2, 6] {
        assert_eq!(Sockopt::read(number, &int(0)), Err(Errno::INVAL), "{number}");
    }
}

#[test]
fn n2_takes_1_to_31() {
    let n2 = |n| Ok(Sockopt::Circuit(Circuit::N2(Bounded::new(n).unwrap())));
    assert_eq!(Sockopt::read(3, &int(1)), n2(1));
    assert_eq!(Sockopt::read(3, &int(31)), n2(31));
    assert_eq!(Sockopt::read(3, &int(0)), Err(Errno::INVAL));
    assert_eq!(Sockopt::read(3, &int(32)), Err(Errno::INVAL));
}

#[test]
fn the_idle_timeout_takes_any_number_of_minutes_and_0_is_none() {
    assert_eq!(Sockopt::read(7, &int(0)), Ok(Sockopt::Circuit(Circuit::Idle(Minutes(0)))));
    let most = Sockopt::read(7, &int(u32::MAX));
    assert_eq!(most, Ok(Sockopt::Circuit(Circuit::Idle(Minutes(u32::MAX)))));
}

#[test]
fn an_option_reads_its_first_four_octets_and_fewer_are_einval_before_its_number_is_known() {
    let value = [int(30), int(7)].concat();
    assert_eq!(Sockopt::read(1, &value), Ok(Sockopt::Circuit(Circuit::T1(seconds(30)))));
    assert_eq!(Sockopt::read(1, &[30, 0, 0]), Err(Errno::INVAL));
    assert_eq!(Sockopt::read(4, &[30, 0, 0]), Err(Errno::INVAL));
    assert_eq!(Sockopt::read(4, &int(30)), Err(Errno::NOPROTOOPT));
}

#[test]
fn an_option_is_written_as_an_int_cut_to_the_length_asked() {
    let t1 = Sockopt::Circuit(Circuit::T1(seconds(0x0102_0304)));
    assert_eq!(t1.write(length(16)), [0x04, 0x03, 0x02, 0x01]);
    assert_eq!(t1.write(length(4)), [0x04, 0x03, 0x02, 0x01]);
    assert_eq!(t1.write(length(2)), [0x04, 0x03]);
    assert_eq!(t1.write(length(0)), Vec::<u8>::new());
    assert_eq!(Sockopt::T2(seconds(5)).write(length(4)), [5, 0, 0, 0]);
    let n2 = Sockopt::Circuit(Circuit::N2(Bounded::new(31).unwrap()));
    assert_eq!(n2.write(length(4)), [31, 0, 0, 0]);
    assert_eq!(Sockopt::Circuit(Circuit::Idle(Minutes(9))).write(length(4)), [9, 0, 0, 0]);
}

#[test]
fn an_option_never_set_is_the_kernels_default() {
    assert_eq!(Sockopt::default_of(SockoptName::T1), Sockopt::Circuit(Circuit::T1(seconds(120))));
    assert_eq!(Sockopt::default_of(SockoptName::T2), Sockopt::T2(seconds(5)));
    let n2 = Sockopt::Circuit(Circuit::N2(Bounded::new(3).unwrap()));
    assert_eq!(Sockopt::default_of(SockoptName::N2), n2);
    assert_eq!(Sockopt::default_of(SockoptName::T4), Sockopt::Circuit(Circuit::T4(seconds(180))));
    assert_eq!(Sockopt::default_of(SockoptName::Idle), Sockopt::Circuit(Circuit::Idle(Minutes(0))));
}

#[test]
fn each_option_is_named_by_its_number() {
    assert_eq!(Sockopt::Circuit(Circuit::T1(seconds(1))).name(), SockoptName::T1);
    assert_eq!(Sockopt::T2(seconds(1)).name(), SockoptName::T2);
    assert_eq!(Sockopt::Circuit(Circuit::N2(Bounded::new(1).unwrap())).name(), SockoptName::N2);
    assert_eq!(Sockopt::Circuit(Circuit::T4(seconds(1))).name(), SockoptName::T4);
    assert_eq!(Sockopt::Circuit(Circuit::Idle(Minutes(1))).name(), SockoptName::Idle);
}

#[test]
fn t1_n2_t4_and_the_idle_timeout_are_the_circuits_t1_n2_busy_timer_and_idle_timeout() {
    let cases = [
        (Circuit::T1(seconds(30)), Setting::T1(Duration::from_secs(30))),
        (Circuit::N2(Bounded::new(5).unwrap()), Setting::N2(Bounded::new(5).unwrap())),
        (Circuit::T4(seconds(60)), Setting::Busy(Duration::from_secs(60))),
        (Circuit::Idle(Minutes(0)), Setting::Idle(None)),
        (Circuit::Idle(Minutes(5)), Setting::Idle(Some(Duration::from_secs(300)))),
    ];
    for (circuit, setting) in cases {
        assert_eq!(circuit.setting(), setting, "{circuit:?}");
    }
}

#[test]
fn a_call_that_fails_is_the_errno_the_kernels_net_rom_gave() {
    let cases = [
        (packet::NotConnected::Failed(Cause::Protocol(NotConnected::Refused)), Errno::CONNREFUSED),
        (packet::NotConnected::Failed(Cause::Protocol(NotConnected::TimedOut)), Errno::TIMEDOUT),
        (packet::NotConnected::Failed(Cause::Protocol(NotConnected::Unknown)), Errno::CONNREFUSED),
        (packet::NotConnected::Failed(Cause::Local(Local::NoRoute)), Errno::NETUNREACH),
        (packet::NotConnected::Failed(Cause::Local(Local::PortDown)), Errno::NETUNREACH),
        (packet::NotConnected::Failed(Cause::Local(Local::Unanswered)), Errno::TIMEDOUT),
        (packet::NotConnected::Failed(Cause::Local(Local::NoRoom)), Errno::NOBUFS),
        (packet::NotConnected::Error(packet::Error::Gone(Gone::Ended)), Errno::NETDOWN),
        (
            packet::NotConnected::Error(packet::Error::Refused(status::refused(
                ErrorReason::InUse,
                "in use",
            ))),
            Errno::ADDRINUSE,
        ),
    ];
    for (why, errno) in cases {
        assert_eq!(connect_failed(&why), errno, "{why:?}");
    }
}

fn any_sockaddr() -> impl Strategy<Value = Sockaddr> {
    (any_id(), proptest::option::of(any_id()))
        .prop_map(|(call, digipeater)| Sockaddr { call, digipeater })
}

fn any_numbered_option() -> impl Strategy<Value = (i32, Sockopt)> {
    prop_oneof![
        (1..=u32::MAX).prop_map(|n| (1, Sockopt::Circuit(Circuit::T1(seconds(n))))),
        (1..=u32::MAX).prop_map(|n| (2, Sockopt::T2(seconds(n)))),
        (1..=31u32).prop_map(|n| (3, Sockopt::Circuit(Circuit::N2(Bounded::new(n).unwrap())))),
        (1..=u32::MAX).prop_map(|n| (6, Sockopt::Circuit(Circuit::T4(seconds(n))))),
        any::<u32>().prop_map(|n| (7, Sockopt::Circuit(Circuit::Idle(Minutes(n))))),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_sockaddr_reads_back_as_written(sockaddr in any_sockaddr()) {
        prop_assert_eq!(Sockaddr::read(&sockaddr.write()), Ok(sockaddr));
        prop_assert_eq!(Sockaddr::called(&sockaddr.write()), Ok(sockaddr.call()));
    }

    #[test]
    fn any_octets_are_a_sockaddr_or_einval(octets in vec(any::<u8>(), 0..80)) {
        match Sockaddr::read(&octets) {
            Ok(_) => prop_assert!((16..=72).contains(&octets.len())),
            Err(errno) => prop_assert_eq!(errno, Errno::INVAL),
        }
        match Sockaddr::called(&octets) {
            Ok(_) => prop_assert!(octets.len() == 16 || octets.len() == 72),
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
