// SPDX-License-Identifier: ISC

use std::time::Duration;

use packet_api::v1::ErrorReason;
use proptest::collection::vec;
use proptest::prelude::*;
use rustix::io::Errno;
use urf::netrom::routing::Quality;
use urf::netrom::wire::{CallStatus, NotConnected, Setting};
use urf::packet::calls::Cause;
use urf::packet::wire::{Bounded, Local};
use urf::packet::{self, Gone, status};
use urf::station;
use urf::station::testing::id;

use super::*;
use crate::linux::ax25::Device;
use crate::linux::{Minutes, OptionLength, Seconds};
use crate::testing::addresses::{
    G4KLX, G4KLX_WRITTEN, KZ2X_2, KZ2X_2_WRITTEN, N0CALL_7, N0CALL_7_WRITTEN, NOT_A_CALL,
};
use crate::testing::{short_sockaddr_netrom as short, sockaddr_netrom as full};

const NETROM_FAMILY: [u8; 2] = [0x06, 0x00];
const AX25_FAMILY: [u8; 2] = [0x03, 0x00];
const PADDING: [u8; 3] = [0, 0, 0];
const NO_DIGIS: [u8; 4] = [0, 0, 0, 0];
const ONE_DIGI: [u8; 4] = [1, 0, 0, 0];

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
    assert_eq!(Sockopt::read(1, &int(1)), Ok(Sockopt::Circuit(CircuitOption::T1(seconds(1)))));
    let most = Sockopt::read(1, &int(u32::MAX));
    assert_eq!(most, Ok(Sockopt::Circuit(CircuitOption::T1(seconds(u32::MAX)))));
    assert_eq!(Sockopt::read(2, &int(5)), Ok(Sockopt::T2(seconds(5))));
    assert_eq!(Sockopt::read(6, &int(180)), Ok(Sockopt::Circuit(CircuitOption::T4(seconds(180)))));
    for number in [1, 2, 6] {
        assert_eq!(Sockopt::read(number, &int(0)), Err(Errno::INVAL), "{number}");
    }
}

#[test]
fn n2_takes_1_to_31() {
    let n2 = |n| Ok(Sockopt::Circuit(CircuitOption::N2(Bounded::new(n).unwrap())));
    assert_eq!(Sockopt::read(3, &int(1)), n2(1));
    assert_eq!(Sockopt::read(3, &int(31)), n2(31));
    assert_eq!(Sockopt::read(3, &int(0)), Err(Errno::INVAL));
    assert_eq!(Sockopt::read(3, &int(32)), Err(Errno::INVAL));
}

#[test]
fn the_idle_timeout_takes_any_number_of_minutes_and_0_is_none() {
    assert_eq!(Sockopt::read(7, &int(0)), Ok(Sockopt::Circuit(CircuitOption::Idle(Minutes(0)))));
    let most = Sockopt::read(7, &int(u32::MAX));
    assert_eq!(most, Ok(Sockopt::Circuit(CircuitOption::Idle(Minutes(u32::MAX)))));
}

#[test]
fn an_option_reads_its_first_four_octets_and_fewer_are_einval_before_its_number_is_known() {
    let value = [int(30), int(7)].concat();
    assert_eq!(Sockopt::read(1, &value), Ok(Sockopt::Circuit(CircuitOption::T1(seconds(30)))));
    assert_eq!(Sockopt::read(1, &[30, 0, 0]), Err(Errno::INVAL));
    assert_eq!(Sockopt::read(4, &[30, 0, 0]), Err(Errno::INVAL));
    assert_eq!(Sockopt::read(4, &int(30)), Err(Errno::NOPROTOOPT));
}

#[test]
fn an_option_is_written_as_an_int_cut_to_the_length_asked() {
    let t1 = Sockopt::Circuit(CircuitOption::T1(seconds(0x0102_0304)));
    assert_eq!(t1.write(length(16)), [0x04, 0x03, 0x02, 0x01]);
    assert_eq!(t1.write(length(4)), [0x04, 0x03, 0x02, 0x01]);
    assert_eq!(t1.write(length(2)), [0x04, 0x03]);
    assert_eq!(t1.write(length(0)), Vec::<u8>::new());
    assert_eq!(Sockopt::T2(seconds(5)).write(length(4)), [5, 0, 0, 0]);
    let n2 = Sockopt::Circuit(CircuitOption::N2(Bounded::new(31).unwrap()));
    assert_eq!(n2.write(length(4)), [31, 0, 0, 0]);
    assert_eq!(Sockopt::Circuit(CircuitOption::Idle(Minutes(9))).write(length(4)), [9, 0, 0, 0]);
}

#[test]
fn an_option_never_set_is_the_kernels_default() {
    assert_eq!(
        Sockopt::default_of(SockoptName::T1),
        Sockopt::Circuit(CircuitOption::T1(seconds(120)))
    );
    assert_eq!(Sockopt::default_of(SockoptName::T2), Sockopt::T2(seconds(5)));
    let n2 = Sockopt::Circuit(CircuitOption::N2(Bounded::new(3).unwrap()));
    assert_eq!(Sockopt::default_of(SockoptName::N2), n2);
    assert_eq!(
        Sockopt::default_of(SockoptName::T4),
        Sockopt::Circuit(CircuitOption::T4(seconds(180)))
    );
    assert_eq!(
        Sockopt::default_of(SockoptName::Idle),
        Sockopt::Circuit(CircuitOption::Idle(Minutes(0)))
    );
}

#[test]
fn each_option_is_named_by_its_number() {
    assert_eq!(Sockopt::Circuit(CircuitOption::T1(seconds(1))).name(), SockoptName::T1);
    assert_eq!(Sockopt::T2(seconds(1)).name(), SockoptName::T2);
    assert_eq!(
        Sockopt::Circuit(CircuitOption::N2(Bounded::new(1).unwrap())).name(),
        SockoptName::N2
    );
    assert_eq!(Sockopt::Circuit(CircuitOption::T4(seconds(1))).name(), SockoptName::T4);
    assert_eq!(Sockopt::Circuit(CircuitOption::Idle(Minutes(1))).name(), SockoptName::Idle);
}

#[test]
fn t1_n2_t4_and_the_idle_timeout_are_the_circuits_t1_n2_busy_timer_and_idle_timeout() {
    let cases = [
        (CircuitOption::T1(seconds(30)), Setting::T1(Duration::from_secs(30))),
        (CircuitOption::N2(Bounded::new(5).unwrap()), Setting::N2(Bounded::new(5).unwrap())),
        (CircuitOption::T4(seconds(60)), Setting::Busy(Duration::from_secs(60))),
        (CircuitOption::Idle(Minutes(0)), Setting::Idle(None)),
        (CircuitOption::Idle(Minutes(5)), Setting::Idle(Some(Duration::from_secs(300)))),
    ];
    for (circuit, setting) in cases {
        assert_eq!(circuit.setting(), setting, "{circuit:?}");
    }
}

#[test]
fn a_t1_or_t4_longer_than_an_hour_is_given_to_packetd_as_an_hour() {
    for (asked, given) in [(3_599, 3_599), (3_600, 3_600), (3_601, 3_600), (u32::MAX, 3_600)] {
        let given = Duration::from_secs(given);
        assert_eq!(CircuitOption::T1(seconds(asked)).setting(), Setting::T1(given), "{asked}");
        assert_eq!(CircuitOption::T4(seconds(asked)).setting(), Setting::Busy(given), "{asked}");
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
    (any::<station::Id>(), proptest::option::of(any::<station::Id>()))
        .prop_map(|(call, digipeater)| Sockaddr { call, digipeater })
}

fn any_numbered_option() -> impl Strategy<Value = (i32, Sockopt)> {
    prop_oneof![
        (1..=u32::MAX).prop_map(|n| (1, Sockopt::Circuit(CircuitOption::T1(seconds(n))))),
        (1..=u32::MAX).prop_map(|n| (2, Sockopt::T2(seconds(n)))),
        (1..=31u32)
            .prop_map(|n| (3, Sockopt::Circuit(CircuitOption::N2(Bounded::new(n).unwrap())))),
        (1..=u32::MAX).prop_map(|n| (6, Sockopt::Circuit(CircuitOption::T4(seconds(n))))),
        any::<u32>().prop_map(|n| (7, Sockopt::Circuit(CircuitOption::Idle(Minutes(n))))),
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

const NETROM_NEIGH: i32 = 0;
const NETROM_NODE: i32 = 1;

struct NrRoute<'a> {
    kind: i32,
    callsign: [u8; 7],
    device: &'a [u8],
    quality: u32,
    ndigis: u32,
    digipeaters: &'a [[u8; 7]],
}

fn nr_route(route: &NrRoute<'_>) -> Vec<u8> {
    let mut device = [0; 16];
    device[..route.device.len()].copy_from_slice(route.device);
    let mut octets = [
        &route.kind.to_le_bytes()[..],
        &route.callsign,
        &device,
        &[0],
        &route.quality.to_le_bytes(),
        b"KZNODE\0",
        &G4KLX,
        &[0, 0],
        &6_u32.to_le_bytes(),
        &route.ndigis.to_le_bytes(),
    ]
    .concat();
    octets.extend(route.digipeaters.iter().flatten());
    octets.resize(112, 0);
    octets
}

fn neighbor_on_ax0() -> NrRoute<'static> {
    NrRoute {
        kind: NETROM_NEIGH,
        callsign: N0CALL_7,
        device: b"ax0",
        quality: 192,
        ndigis: 1,
        digipeaters: &[G4KLX],
    }
}

fn ax0() -> Device {
    Device::new(b"ax0")
}

#[test]
fn siocaddrt_siocdelrt_and_siocnrdecobs_are_the_superusers_and_any_other_request_is_einval() {
    assert_eq!(AdminName::read(0x890b), Ok(AdminName::AddRoute));
    assert_eq!(AdminName::read(0x890c), Ok(AdminName::DeleteRoute));
    assert_eq!(AdminName::read(0x89e2), Ok(AdminName::DecrementObsolescence));
    for request in [0x89e0, 0x89e1, 0x89e3, 0x890d, 0x5411, 0x541b, 0] {
        assert_eq!(AdminName::read(request), Err(Errno::INVAL), "{request:#x}");
    }
}

#[test]
fn a_neighbor_added_is_its_address_quality_and_digipeaters_on_the_device_named() {
    let given = nr_route(&neighbor_on_ax0());
    let neighbor = Neighbor {
        address: id("N0CALL-7"),
        quality: Quality::new(192).unwrap(),
        digipeaters: urf::ax25::wire::Path::new(vec![id("G4KLX")]).unwrap(),
    };
    let added = Admin::AddRoute { device: ax0(), route: Route::Neighbor(neighbor) };
    assert_eq!(Admin::read(AdminName::AddRoute, &given), Ok(added));
}

#[test]
fn a_node_added_or_deleted_is_a_route_to_a_node_on_the_device_named() {
    let node = NrRoute { kind: NETROM_NODE, quality: 0, ..neighbor_on_ax0() };
    let added = Admin::AddRoute { device: ax0(), route: Route::Node };
    assert_eq!(Admin::read(AdminName::AddRoute, &nr_route(&node)), Ok(added));
    let deleted = Admin::DeleteRoute { device: ax0(), route: Route::Node };
    assert_eq!(Admin::read(AdminName::DeleteRoute, &nr_route(&node)), Ok(deleted));
}

#[test]
fn a_route_added_with_more_than_eight_digipeaters_is_einval_to_a_node_as_to_a_neighbor() {
    for kind in [NETROM_NEIGH, NETROM_NODE] {
        let given = NrRoute { kind, ndigis: 9, digipeaters: &[G4KLX; 9], ..neighbor_on_ax0() };
        assert_eq!(Admin::read(AdminName::AddRoute, &nr_route(&given)), Err(Errno::INVAL));
    }
}

#[test]
fn a_neighbor_added_with_a_quality_packetd_cannot_take_or_no_callsign_is_einval() {
    let cases = [
        NrRoute { quality: 0, ..neighbor_on_ax0() },
        NrRoute { quality: 256, ..neighbor_on_ax0() },
        NrRoute { callsign: NOT_A_CALL, ..neighbor_on_ax0() },
        NrRoute { digipeaters: &[NOT_A_CALL], ..neighbor_on_ax0() },
        NrRoute { kind: 2, ..neighbor_on_ax0() },
        NrRoute { kind: -1, ..neighbor_on_ax0() },
    ];
    for given in cases {
        let read = Admin::read(AdminName::AddRoute, &nr_route(&given));
        assert_eq!(read, Err(Errno::INVAL), "{:?} {}", given.callsign, given.quality);
    }
}

#[test]
fn a_neighbor_deleted_is_its_callsign_on_the_device_whatever_its_quality_and_digipeaters() {
    let given =
        NrRoute { quality: 0, ndigis: 9, digipeaters: &[NOT_A_CALL; 8], ..neighbor_on_ax0() };
    let deleted = Admin::DeleteRoute { device: ax0(), route: Route::Neighbor(id("N0CALL-7")) };
    assert_eq!(Admin::read(AdminName::DeleteRoute, &nr_route(&given)), Ok(deleted));
    let other = NrRoute { kind: 2, ..neighbor_on_ax0() };
    assert_eq!(Admin::read(AdminName::DeleteRoute, &nr_route(&other)), Err(Errno::INVAL));
}

#[test]
fn the_device_is_read_to_its_first_nul_and_no_further_than_fifteen_octets() {
    let long = NrRoute { device: b"abcdefghijklmnop", ..neighbor_on_ax0() };
    let Ok(Admin::AddRoute { device, .. }) = Admin::read(AdminName::AddRoute, &nr_route(&long))
    else {
        panic!("a long device name refused");
    };
    assert_eq!(device, Device::new(b"abcdefghijklmno"));
}

#[test]
fn siocnrdecobs_carries_nothing_and_a_route_struct_too_short_is_einval() {
    assert_eq!(
        Admin::read(AdminName::DecrementObsolescence, &[]),
        Ok(Admin::DecrementObsolescence)
    );
    let short = &nr_route(&neighbor_on_ax0())[..111];
    assert_eq!(Admin::read(AdminName::AddRoute, short), Err(Errno::INVAL));
    assert_eq!(Admin::read(AdminName::DeleteRoute, short), Err(Errno::INVAL));
}

fn any_admin_name() -> impl Strategy<Value = AdminName> {
    prop_oneof![
        Just(AdminName::AddRoute),
        Just(AdminName::DeleteRoute),
        Just(AdminName::DecrementObsolescence),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_request_number_is_a_request_of_the_superusers_or_einval(
        request in prop_oneof![any::<u64>(), 0x89e0..0x89f0_u64, 0x8900..0x8910_u64],
    ) {
        match AdminName::read(request) {
            Ok(_) => prop_assert!([0x890b, 0x890c, 0x89e2].contains(&request)),
            Err(errno) => prop_assert_eq!(errno, Errno::INVAL),
        }
    }

    #[test]
    fn any_argument_is_a_request_of_the_superusers_or_einval(
        name in any_admin_name(),
        argument in vec(any::<u8>(), 0..128),
    ) {
        if let Err(errno) = Admin::read(name, &argument) {
            prop_assert_eq!(errno, Errno::INVAL);
        }
    }
}

#[test]
fn a_timer_that_runs_is_in_whole_seconds_and_the_idle_timer_in_whole_minutes() {
    let status = CallStatus {
        t1_left: Some(Duration::from_millis(119_900)),
        t2_left: Some(Duration::from_millis(4100)),
        busy_left: Some(Duration::from_secs(180)),
        idle_left: Some(Duration::from_secs(1199)),
        tries: 2,
    };
    assert_eq!(Running::from(status), Running { retries: 1, t1: 119, t2: 4, t4: 180, idle: 19 });
}

#[test]
fn a_timer_that_does_not_run_is_0_and_the_first_try_of_a_frame_is_no_retry() {
    for tries in [0, 1] {
        let status =
            CallStatus { t1_left: None, t2_left: None, busy_left: None, idle_left: None, tries };
        let none = Running { retries: 0, t1: 0, t2: 0, t4: 0, idle: 0 };
        assert_eq!(Running::from(status), none, "{tries}");
    }
}
