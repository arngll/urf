// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use proptest::collection::vec;
use proptest::prelude::*;
use rax25_wire::ioctl::{Shape, interface};
use rustix::io::Errno;
use tonic::Status;
use urf::packet::wire::{Bounded, Local, Malformed};
use urf::packet::{self, Gone, status};
use urf::rose;
use urf::station::testing::id;
use urf::{interface, port};

use super::*;
use crate::config::{Address, Addressing};

const NAMED_AX0: [u8; 40] = [
    b'a', b'x', b'0', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

fn ifreq(bytes: [u8; 40]) -> Ifreq {
    Ifreq::read(&bytes).unwrap()
}

#[test]
fn the_five_interface_requests_are_read_from_their_numbers() {
    assert_eq!(Ioctl::read(0x8927), Ok(Ioctl::HardwareAddress));
    assert_eq!(Ioctl::read(0x8913), Ok(Ioctl::Flags));
    assert_eq!(Ioctl::read(0x8933), Ok(Ioctl::Index));
    assert_eq!(Ioctl::read(0x8910), Ok(Ioctl::Name));
    assert_eq!(Ioctl::read(0x8921), Ok(Ioctl::Mtu));
}

#[test]
fn the_four_changes_to_an_interface_are_read_from_their_numbers() {
    assert_eq!(Ioctl::read(0x8916), Ok(Ioctl::SetAddress));
    assert_eq!(Ioctl::read(0x8924), Ok(Ioctl::SetHardwareAddress));
    assert_eq!(Ioctl::read(0x8922), Ok(Ioctl::SetMtu));
    assert_eq!(Ioctl::read(0x8914), Ok(Ioctl::SetFlags));
}

#[test]
fn any_other_interface_request_is_enotty() {
    for request in [0x8915, 0x8917, 0x8912, 0, u64::MAX] {
        assert_eq!(Ioctl::read(request), Err(Errno::NOTTY), "{request:#x}");
    }
}

#[test]
fn an_ifreq_is_forty_octets_as_the_wires_shape_for_each_interface_request_says() {
    assert_eq!(Ifreq::SIZE, 40);
    let requests = [0x8927, 0x8913, 0x8933, 0x8910, 0x8921, 0x8916, 0x8924, 0x8922, 0x8914];
    for request in requests {
        let both = Some(Shape { copied_in: Ifreq::SIZE, copied_out: Ifreq::SIZE });
        assert_eq!(interface(request), both, "{request:#x}");
    }
}

#[test]
fn an_ifreq_of_another_length_is_einval() {
    assert_eq!(Ifreq::read(&[0; 39]).err(), Some(Errno::INVAL));
    assert_eq!(Ifreq::read(&[0; 41]).err(), Some(Errno::INVAL));
    assert_eq!(Ifreq::read(&[]).err(), Some(Errno::INVAL));
}

fn with_union(union: &[u8]) -> Ifreq {
    let mut bytes = NAMED_AX0;
    bytes[16..16 + union.len()].copy_from_slice(union);
    ifreq(bytes)
}

#[test]
fn an_ifreqs_hardware_address_is_read_by_its_type() {
    let ax25 = with_union(&[0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x02]);
    assert_eq!(ax25.hardware_address(), Some(Address::Ax25(id("KZ2X-1"))));
    let netrom = with_union(&[0x00, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x64]);
    assert_eq!(netrom.hardware_address(), Some(Address::Netrom(id("KZ2X-2"))));
    let rose = with_union(&[0x0e, 0x01, 0x31, 0x00, 0x12, 0x34, 0x56]);
    let address = "3100123456".parse::<rose::Address>().unwrap();
    assert_eq!(rose.hardware_address(), Some(Address::Rose(address)));
}

#[test]
fn an_ifreq_of_another_type_or_with_octets_that_are_no_address_has_no_hardware_address() {
    let ether = with_union(&[0x01, 0x00, 0xb4, 0x2e, 0x99, 0xfe, 0x07, 0x98]);
    assert_eq!(ether.hardware_address(), None);
    let ax25 = with_union(&[0x03, 0x00, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(ax25.hardware_address(), None);
    let rose = with_union(&[0x0e, 0x01, 0x31, 0x00, 0x12, 0x34, 0x5a]);
    assert_eq!(rose.hardware_address(), None);
}

#[test]
fn an_ifreqs_flags_are_the_short_at_the_start_of_its_union() {
    assert_eq!(with_union(&[0xc1, 0x00]).flags(), 0xc1);
    assert_eq!(with_union(&[0x43, 0x10]).flags(), 0x1043);
}

#[test]
fn an_ifreqs_name_ends_at_its_first_nul() {
    assert_eq!(ifreq(NAMED_AX0).name(), b"ax0");
}

#[test]
fn an_ifreqs_name_ends_at_its_sixteenth_octet_which_the_kernel_makes_nul() {
    let mut bytes = [b'n'; 40];
    bytes[16..].fill(0);
    let read = ifreq(bytes);
    assert_eq!(read.name(), b"nnnnnnnnnnnnnnn");
    assert_eq!(read.as_bytes()[..16], *b"nnnnnnnnnnnnnnn\0");
}

#[test]
fn an_ifreqs_name_is_looked_up_without_an_alias_after_a_colon() {
    let mut bytes = NAMED_AX0;
    bytes[3..5].copy_from_slice(b":1");
    let read = ifreq(bytes);
    assert_eq!(read.name(), b"ax0");
    assert_eq!(read.as_bytes()[..6], *b"ax0:1\0");
}

#[test]
fn an_ifreqs_index_is_the_int_at_the_start_of_its_union() {
    let mut bytes = [0; 40];
    bytes[16..20].copy_from_slice(&[0x02, 0x00, 0x58, 0x41]);
    assert_eq!(ifreq(bytes).index(), 0x4158_0002);
}

#[test]
fn an_ax25_hardware_address_is_arphrd_ax25_and_the_octets_kissattach_writes() {
    let written = ifreq(NAMED_AX0).with_hardware_address(Address::Ax25(id("KZ2X-1")));
    let expected: [u8; 40] = [
        b'a', b'x', b'0', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x03, 0x00, 0x96, 0xb4, 0x64,
        0xb0, 0x40, 0x40, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(written.as_bytes(), expected);
}

#[test]
fn a_netrom_hardware_address_is_arphrd_netrom_and_the_octets_nrattach_writes() {
    let written = ifreq(NAMED_AX0).with_hardware_address(Address::Netrom(id("N0CALL-15")));
    let expected: [u8; 40] = [
        b'a', b'x', b'0', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00, 0x00, 0x9c, 0x60, 0x86,
        0x82, 0x98, 0x98, 0x1e, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(written.as_bytes(), expected);
}

#[test]
fn a_rose_hardware_address_is_arphrd_rose_and_five_bcd_octets() {
    let address = "3100123456".parse::<rose::Address>().unwrap();
    let written = ifreq(NAMED_AX0).with_hardware_address(Address::Rose(address));
    let expected: [u8; 40] = [
        b'a', b'x', b'0', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x0e, 0x01, 0x31, 0x00, 0x12,
        0x34, 0x56, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    assert_eq!(written.as_bytes(), expected);
}

#[test]
fn a_hardware_address_leaves_the_octets_after_it_as_the_program_gave_them() {
    let mut given = [0xff; 40];
    given[..16].copy_from_slice(b"rose0\0\0\0\0\0\0\0\0\0\0\0");
    let address = "3100123456".parse::<rose::Address>().unwrap();
    let written = ifreq(given).with_hardware_address(Address::Rose(address));
    let expected: [u8; 40] = [
        b'r', b'o', b's', b'e', b'0', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x0e, 0x01, 0x31, 0x00,
        0x12, 0x34, 0x56, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff,
    ];
    assert_eq!(written.as_bytes(), expected);
}

fn links() -> [Addressing; 3] {
    [
        Addressing::Ax25 { port: "vhf".parse::<port::Name>().unwrap(), id: id("KZ2X-1") },
        Addressing::Netrom { id: id("KZ2X-2"), alias: None },
        Addressing::Rose { address: "3100123456".parse::<rose::Address>().unwrap() },
    ]
}

#[test]
fn an_interface_down_has_the_flags_the_kernel_gave_its_device() {
    let [ax25, netrom, rose] = links();
    let down = [flags(&ax25, State::Down), flags(&netrom, State::Down), flags(&rose, State::Down)];
    assert_eq!(down, [0x1002, 0x0080, 0x0080]);
}

#[test]
fn an_interface_up_adds_iff_up_and_iff_running() {
    let [ax25, netrom, rose] = links();
    let up = [flags(&ax25, State::Up), flags(&netrom, State::Up), flags(&rose, State::Up)];
    assert_eq!(up, [0x1043, 0x00c1, 0x00c1]);
}

#[test]
fn flags_are_written_as_the_short_at_the_start_of_the_union() {
    let written = ifreq([0xff; 40]).with_flags(0x1043);
    assert_eq!(written.as_bytes()[16..20], [0x43, 0x10, 0xff, 0xff]);
}

#[test]
fn an_index_is_written_as_the_int_at_the_start_of_the_union() {
    let written = ifreq([0xff; 40]).with_index(0x4158_0003);
    assert_eq!(written.as_bytes()[16..24], [0x03, 0x00, 0x58, 0x41, 0xff, 0xff, 0xff, 0xff]);
}

#[test]
fn a_name_is_written_with_its_nul_and_leaves_the_octets_after_it() {
    let mut given = [0xff; 40];
    given[16..20].copy_from_slice(&[0x02, 0x00, 0x58, 0x41]);
    let written = ifreq(given).with_name(&interface::Name::parse("rose0").unwrap());
    let expected: [u8; 40] = [
        b'r', b'o', b's', b'e', b'0', 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0,
        0x02, 0x00, 0x58, 0x41, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ];
    assert_eq!(written.as_bytes(), expected);
}

#[test]
fn a_name_of_fifteen_octets_fills_the_name_to_its_nul() {
    let written = ifreq([0xff; 40]).with_name(&interface::Name::parse("abcdefghijklmno").unwrap());
    assert_eq!(written.as_bytes()[..17], *b"abcdefghijklmno\0\xff");
}

#[test]
fn an_mtu_is_written_as_the_int_at_the_start_of_the_union() {
    let written = ifreq([0xff; 40]).with_mtu(256);
    assert_eq!(written.as_bytes()[16..24], [0x00, 0x01, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff]);
}

#[test]
fn each_family_has_the_mtu_the_kernel_gave_its_device() {
    let [ax25, netrom, rose] = links();
    assert_eq!([mtu(&ax25), mtu(&netrom), mtu(&rose)], [256, 236, 249]);
}

#[test]
fn an_interfaces_line_in_proc_net_dev_is_the_kernels_with_every_counter_zero() {
    let cases = [
        (
            "ax0",
            "   ax0:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n",
        ),
        (
            "rose0",
            " rose0:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n",
        ),
        (
            "abcdefghijklmno",
            "abcdefghijklmno:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n",
        ),
    ];
    for (name, line) in cases {
        assert_eq!(net_dev_line(&interface::Name::parse(name).unwrap()), line);
    }
}

fn backlog(count: u32) -> Backlog {
    Backlog(Bounded::new(count).unwrap())
}

#[test]
fn a_backlog_from_0_to_4096_is_the_number_given() {
    for given in [0_i32, 1, 5, 128, 4095, 4096] {
        assert_eq!(Backlog::new(given), backlog(given.cast_unsigned()), "{given}");
    }
}

#[test]
fn a_backlog_below_zero_or_above_4096_is_4096() {
    for given in [-1, -5, i32::MIN, 4097, 65_536, i32::MAX] {
        assert_eq!(Backlog::new(given), backlog(4096), "{given}");
    }
}

#[test]
fn a_call_is_queued_until_more_than_the_backlog_wait() {
    let cases = [
        (0, 0, Queue::Room),
        (0, 1, Queue::Full),
        (1, 0, Queue::Room),
        (1, 1, Queue::Room),
        (1, 2, Queue::Full),
        (5, 5, Queue::Room),
        (5, 6, Queue::Full),
        (4096, 4096, Queue::Room),
        (4096, 4097, Queue::Full),
        (4096, u32::MAX, Queue::Full),
    ];
    for (count, waiting, queue) in cases {
        assert_eq!(backlog(count).queue(waiting), queue, "{count} {waiting}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_backlog_is_either_the_number_given_or_4096(given in any::<i32>()) {
        let kept = Backlog::new(given);
        prop_assert!(kept == backlog(4096) || i64::from(given) == i64::from(kept.0.get()));
    }

    #[test]
    fn as_many_calls_as_the_backlog_may_wait(count in 0..=4096u32) {
        prop_assert_eq!(backlog(count).queue(count), Queue::Room);
    }

    #[test]
    fn a_full_queue_stays_full_as_more_calls_wait(
        count in 0..=4096u32,
        waiting in any::<u32>(),
        more in any::<u32>(),
    ) {
        if backlog(count).queue(waiting) == Queue::Full {
            prop_assert_eq!(backlog(count).queue(waiting.saturating_add(more)), Queue::Full);
        }
    }

    #[test]
    fn an_ifreq_reads_back_as_written_with_its_name_ended(mut octets in vec(any::<u8>(), 40)) {
        octets[15] = 0;
        let read = Ifreq::read(&octets).unwrap();
        prop_assert_eq!(read.as_bytes(), &octets[..]);
    }

    #[test]
    fn any_octets_are_an_ifreq_or_einval(octets in vec(any::<u8>(), 0..48)) {
        match Ifreq::read(&octets) {
            Ok(read) => prop_assert_eq!(read.as_bytes().len(), 40),
            Err(errno) => prop_assert_eq!((errno, octets.len() == 40), (Errno::INVAL, false)),
        }
    }

    #[test]
    fn any_request_number_is_one_of_the_nine_or_enotty(request in any::<u64>()) {
        let nine = [0x8927, 0x8913, 0x8933, 0x8910, 0x8921, 0x8916, 0x8924, 0x8922, 0x8914];
        prop_assert_eq!(Ioctl::read(request).is_ok(), nine.contains(&request));
    }
}

#[test]
fn each_reason_packetd_gives_for_an_ax25_circuit_ending_is_the_error_the_kernel_left_pending() {
    use urf::ax25::wire::Ended;
    assert_eq!(ax25::ended(Ended::Disconnected), None);
    assert_eq!(ax25::ended(Ended::DmAllAcknowledged), Some(Errno::CONNRESET));
    assert_eq!(ax25::ended(Ended::Reset), Some(Errno::CONNRESET));
    assert_eq!(ax25::ended(Ended::TimedOut), Some(Errno::TIMEDOUT));
    assert_eq!(ax25::ended(Ended::FrameReject), Some(Errno::CONNRESET));
    assert_eq!(ax25::ended(Ended::Shutdown), None);
    assert_eq!(ax25::ended(Ended::ShutdownUnacknowledged), Some(Errno::TIMEDOUT));
}

#[test]
fn each_reason_packetd_gives_for_a_netrom_circuit_ending_is_the_error_the_kernel_left_pending() {
    use urf::netrom::wire::Ended;
    assert_eq!(netrom::ended(Ended::Disconnected), None);
    assert_eq!(netrom::ended(Ended::TimedOut), Some(Errno::TIMEDOUT));
    assert_eq!(netrom::ended(Ended::Reset), Some(Errno::CONNRESET));
    assert_eq!(netrom::ended(Ended::Shutdown), None);
    assert_eq!(netrom::ended(Ended::ShutdownUnacknowledged), Some(Errno::TIMEDOUT));
}

#[test]
fn each_reason_packetd_ends_a_circuit_for_itself_is_the_error_left_pending() {
    assert_eq!(pending_error_of_local(Local::Idle), None);
    assert_eq!(pending_error_of_local(Local::Unanswered), Some(Errno::TIMEDOUT));
    assert_eq!(pending_error_of_local(Local::PortDown), Some(Errno::NETUNREACH));
    assert_eq!(pending_error_of_local(Local::OwnerGone), Some(Errno::NETDOWN));
    assert_eq!(pending_error_of_local(Local::Stopping), Some(Errno::NETDOWN));
    assert_eq!(pending_error_of_local(Local::Abandoned), Some(Errno::CONNABORTED));
    assert_eq!(pending_error_of_local(Local::EndpointClosed), Some(Errno::CONNABORTED));
    assert_eq!(pending_error_of_local(Local::Aborted), Some(Errno::CONNABORTED));
    assert_eq!(pending_error_of_local(Local::NoRoute), Some(Errno::HOSTUNREACH));
    assert_eq!(pending_error_of_local(Local::NoRoom), Some(Errno::NOBUFS));
    assert_eq!(pending_error_of_local(Local::AlreadyLinked), Some(Errno::ADDRINUSE));
}

#[test]
fn a_circuit_lost_with_packetd_leaves_enetdown_pending() {
    use urf::packet::calls::Rose;
    use urf::packet::{Closed, Gone};
    let lost: Closed<Rose> = Closed::Gone(Gone::Ended);
    assert_eq!(pending_error(&lost, |_| None), Some(Errno::NETDOWN));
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
        (ErrorReason::AddressNotAvailable, Errno::ADDRNOTAVAIL),
        (ErrorReason::ModeNotOffered, Errno::OPNOTSUPP),
        (ErrorReason::NotLive, Errno::INVAL),
        (ErrorReason::TooLong, Errno::MSGSIZE),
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
        (ErrorReason::NoDescriptorSocket, Errno::PROTO),
    ];
    for (reason, errno) in cases {
        assert_eq!(errno_of(&refused(reason)), errno, "{reason:?}");
    }
}

#[test]
fn a_packet_that_packetd_refuses_for_its_length_is_emsgsize() {
    let too_long = packet::Error::from(status::too_long(&Malformed::new("ax25.info", "long"), 97));
    assert!(matches!(too_long, packet::Error::TooLong { largest: 97, .. }));
    assert_eq!(errno_of(&too_long), Errno::MSGSIZE);
}

#[test]
fn seconds_are_any_number_from_1() {
    assert_eq!(Seconds::new(0), None);
    assert_eq!(Seconds::new(1).unwrap().duration(), Duration::from_secs(1));
    assert_eq!(Seconds::new(u32::MAX).unwrap().duration(), Duration::from_secs(4_294_967_295));
}

#[test]
fn minutes_are_that_many_minutes_and_0_is_no_limit() {
    assert_eq!(Minutes(0).duration(), None);
    assert_eq!(Minutes(1).duration(), Some(Duration::from_secs(60)));
    assert_eq!(Minutes(u32::MAX).duration(), Some(Duration::from_secs(257_698_037_700)));
}
