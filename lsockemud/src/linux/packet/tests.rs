// SPDX-License-Identifier: ISC

use bytes::Bytes;
use proptest::collection::vec;
use proptest::prelude::*;
use rustix::io::Errno;
use urf::types::ax25::Frame;
use urf::types::interface;
use urf::types::station::testing::id;
use urf::wire::monitor::Direction;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

use super::*;

const AF_PACKET: [u8; 2] = [0x11, 0x00];
const ARPHRD_AX25: [u8; 2] = [0x03, 0x00];
const ETH_P_AX25_WRITTEN: [u8; 2] = [0x00, 0x02];
const ETH_P_ALL_WRITTEN: [u8; 2] = [0x00, 0x03];
const AX0_INDEX: [u8; 4] = [0x00, 0x00, 0x58, 0x41];
const AX1_INDEX: [u8; 4] = [0x03, 0x00, 0x58, 0x41];
const KZ2X_1_WRITTEN: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x62];
const BEACON: [u8; 7] = [0x84, 0x8a, 0x82, 0x86, 0x9e, 0x9c, 0xe0];
const BEACON_LAST: [u8; 7] = [0x84, 0x8a, 0x82, 0x86, 0x9e, 0x9c, 0xe1];
const BEACON_NEITHER: [u8; 7] = [0x84, 0x8a, 0x82, 0x86, 0x9e, 0x9c, 0x60];
const KZ2X_1_LAST: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0x63];
const KZ2X_1_RESPONDING_LAST: [u8; 7] = [0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40, 0xe3];
const N0CALL_LAST: [u8; 7] = [0x9c, 0x60, 0x86, 0x82, 0x98, 0x98, 0x61];
const W1AW_5_COMMANDED: [u8; 7] = [0xae, 0x62, 0x82, 0xae, 0x40, 0x40, 0xea];
const W1AW_5: [u8; 7] = [0xae, 0x62, 0x82, 0xae, 0x40, 0x40, 0x6a];

fn padded<const N: usize>(octets: &[u8]) -> [u8; N] {
    let mut padded = [0; N];
    padded[..octets.len()].copy_from_slice(octets);
    padded
}

fn name(name: &str) -> interface::Name {
    interface::Name::parse(name).unwrap()
}

fn beacon() -> Frame {
    Frame {
        src: id("KZ2X-1"),
        dst: id("BEACON"),
        via: vec![],
        control: ControlField::U {
            kind: UnnumberedKind::Ui,
            poll_final: PollFinal::Poll(Poll::NoPoll),
        },
        pid: Some(Pid::NoLayer3),
        info: Bytes::from_static(b"hi"),
    }
}

fn beacon_written() -> Vec<u8> {
    [&[0x00][..], &BEACON, &KZ2X_1_LAST, &[0x03, 0xf0], b"hi"].concat()
}

fn written_as_data(frame: &[&[u8]]) -> Result<Frame, Errno> {
    written(&[&[0x00][..], &frame.concat()[..]].concat(), 256)
}

fn membership(ifindex: [u8; 4], kind: u16, alen: u16, length: usize) -> Vec<u8> {
    let mut value = [&ifindex[..], &kind.to_le_bytes(), &alen.to_le_bytes()].concat();
    value.resize(length, 0);
    value
}

#[test]
fn a_sockaddr_of_sixteen_octets_names_a_device_by_its_first_fourteen_up_to_a_nul() {
    let named = padded::<16>(&[0x11, 0x00, b'a', b'x', b'1']);
    assert_eq!(Sockaddr::read(&named), Ok(Sockaddr { device: b"ax1".to_vec() }));
    let long = [&AF_PACKET[..], b"fourteen-chars"].concat();
    assert_eq!(Sockaddr::read(&long), Ok(Sockaddr { device: b"fourteen-chars".to_vec() }));
}

#[test]
fn a_sockaddr_of_any_other_length_is_einval() {
    for length in [0, 2, 15, 17, 18, 20] {
        assert_eq!(Sockaddr::read(&vec![0; length]), Err(Errno::INVAL), "{length}");
    }
}

#[test]
fn a_sockaddr_is_written_as_af_packet_and_the_name_ended_within_fourteen_octets() {
    let ax0 = Sockaddr { device: b"ax0".to_vec() };
    assert_eq!(ax0.write(), padded::<16>(&[0x11, 0x00, b'a', b'x', b'0']));
    let long = Sockaddr { device: b"fourteen-chars".to_vec() };
    assert_eq!(long.write(), padded::<16>(&[&AF_PACKET[..], b"fourteen-char"].concat()));
    assert_eq!(Sockaddr { device: Vec::new() }.write(), padded::<16>(&AF_PACKET));
}

#[test]
fn a_sockaddr_pkt_heard_is_ax25s_hardware_type_the_interfaces_name_and_eth_p_ax25() {
    let expected = [&ARPHRD_AX25[..], &padded::<14>(b"ax0"), &ETH_P_AX25_WRITTEN].concat();
    assert_eq!(SockaddrPkt::received_on(&name("ax0")).write().to_vec(), expected);
}

#[test]
fn a_sockaddr_pkt_names_its_device_in_thirteen_octets_and_gives_a_protocol_only_in_eighteen() {
    let full = [&ARPHRD_AX25[..], b"fourteen-chars", &ETH_P_AX25_WRITTEN].concat();
    let read = SockaddrPkt { hardware: 3, device: b"fourteen-char".to_vec(), protocol: 0x0002 };
    assert_eq!(SockaddrPkt::read(&full), Ok(read));
    let short = padded::<16>(&[0x03, 0x00, b'a', b'x', b'0']);
    let read = SockaddrPkt { hardware: 3, device: b"ax0".to_vec(), protocol: 0 };
    assert_eq!(SockaddrPkt::read(&short), Ok(read.clone()));
    assert_eq!(SockaddrPkt::read(&[&short[..], &[0x00, 0x02, 0x00]].concat()), Ok(read));
}

#[test]
fn a_sockaddr_pkt_shorter_than_a_sockaddr_is_einval() {
    for length in [0, 2, 15] {
        assert_eq!(SockaddrPkt::read(&vec![0; length]), Err(Errno::INVAL), "{length}");
    }
}

#[test]
fn a_sockaddr_ll_heard_is_eth_p_ax25_the_index_ax25_and_host_or_outgoing_with_no_address() {
    let received =
        [&AF_PACKET[..], &ETH_P_AX25_WRITTEN, &AX1_INDEX, &ARPHRD_AX25, &[0x00, 0x00], &[0; 8]]
            .concat();
    assert_eq!(
        SockaddrLl::received_on(0x4158_0003, Direction::Received).write().to_vec(),
        received
    );
    let sent =
        [&AF_PACKET[..], &ETH_P_AX25_WRITTEN, &AX0_INDEX, &ARPHRD_AX25, &[0x04, 0x00], &[0; 8]]
            .concat();
    assert_eq!(SockaddrLl::received_on(0x4158_0000, Direction::Transmitted).write().to_vec(), sent);
}

#[test]
fn a_sockaddr_ll_bound_is_named_by_its_index_type_and_hardware_address_in_nineteen_octets() {
    let bound = SockaddrLl::bound(0x0002, 0x4158_0000, id("KZ2X-1"));
    let expected = [
        &AF_PACKET[..],
        &ETH_P_AX25_WRITTEN,
        &AX0_INDEX,
        &ARPHRD_AX25,
        &[0x00, 0x07],
        &KZ2X_1_WRITTEN,
    ]
    .concat();
    assert_eq!(bound.name(), expected);
}

#[test]
fn a_sockaddr_ll_unbound_is_named_in_twelve_octets_with_index_and_type_0() {
    let expected = [&AF_PACKET[..], &ETH_P_ALL_WRITTEN, &[0; 8]].concat();
    assert_eq!(SockaddrLl::unbound(0x0003).name(), expected);
}

#[test]
fn a_sockaddr_ll_reads_each_field_from_its_octets() {
    let octets = [
        &[0x11, 0x00, 0x00, 0x03][..],
        &[0x05, 0x00, 0x00, 0x00],
        &[0x01, 0x00, 0x02, 0x07],
        &[1, 2, 3, 4, 5, 6, 7, 8],
    ]
    .concat();
    let read = SockaddrLl {
        family: 17,
        protocol: 0x0003,
        ifindex: 5,
        hatype: 1,
        pkttype: 2,
        halen: 7,
        addr: [1, 2, 3, 4, 5, 6, 7, 8],
    };
    assert_eq!(SockaddrLl::read(&octets), Ok(read));
}

#[test]
fn a_sockaddr_ll_shorter_than_twenty_octets_is_einval() {
    for length in [0, 12, 19] {
        assert_eq!(SockaddrLl::read(&vec![0; length]), Err(Errno::INVAL), "{length}");
    }
}

#[test]
fn a_destination_whose_hardware_address_runs_past_the_octets_given_is_einval() {
    let mut octets = [0; 20];
    octets[11] = 9;
    assert_eq!(SockaddrLl::destination(&octets), Err(Errno::INVAL));
    assert_eq!(SockaddrLl::destination(&[&octets[..], &[0]].concat()).map(|ll| ll.halen), Ok(9));
    octets[11] = 8;
    assert_eq!(SockaddrLl::destination(&octets).map(|ll| ll.halen), Ok(8));
}

#[test]
fn a_membership_is_its_index_type_and_address_length() {
    let read = Membership { ifindex: 0x4158_0003, kind: 1, alen: 0 };
    assert_eq!(Membership::read(&membership(AX1_INDEX, 1, 0, 16)), Ok(read));
    let longest = Membership { ifindex: 0x4158_0003, kind: 0, alen: 32 };
    assert_eq!(Membership::read(&membership(AX1_INDEX, 0, 32, 48)), Ok(longest));
}

#[test]
fn a_membership_shorter_than_a_packet_mreq_or_than_its_address_is_einval() {
    assert_eq!(Membership::read(&membership(AX1_INDEX, 1, 0, 15)), Err(Errno::INVAL));
    assert_eq!(Membership::read(&membership(AX1_INDEX, 0, 9, 16)), Err(Errno::INVAL));
    assert_eq!(Membership::read(&membership(AX1_INDEX, 0, 33, 48)), Err(Errno::INVAL));
}

#[test]
fn a_membership_fits_ax25_unless_its_address_is_longer_or_a_multicast_or_unicast_one_short() {
    let fits = |kind, alen| Membership { ifindex: 1, kind, alen }.fits_ax25();
    assert!(fits(1, 0));
    assert!(fits(2, 7));
    assert!(fits(0, 7));
    assert!(fits(3, 7));
    assert!(!fits(1, 8));
    assert!(!fits(0, 6));
    assert!(!fits(3, 0));
}

#[test]
fn a_frame_is_carried_after_the_kiss_data_octet() {
    assert_eq!(carried(&[0x84, 0x8a, 0x03]), [0x00, 0x84, 0x8a, 0x03]);
}

#[test]
fn a_frame_written_is_the_kiss_data_octet_and_an_ax25_frame() {
    assert_eq!(written(&beacon_written(), 256), Ok(beacon()));
}

#[test]
fn an_empty_frame_written_is_einval() {
    assert_eq!(written(&[], 256), Err(Errno::INVAL));
}

#[test]
fn a_frame_written_after_a_kiss_command_other_than_data_is_eopnotsupp() {
    assert_eq!(written(&[0x01, 0x32], 256), Err(Errno::OPNOTSUPP));
    assert_eq!(written(&[0x10, 0x84], 256), Err(Errno::OPNOTSUPP));
}

#[test]
fn a_frame_written_longer_than_the_mtu_and_the_longest_header_is_emsgsize() {
    let mut longest = beacon_written();
    longest.resize(329, b'x');
    assert_eq!(written(&longest, 256).map(|frame| frame.info.len()), Ok(312));
    longest.push(b'x');
    assert_eq!(written(&longest, 256), Err(Errno::MSGSIZE));
    assert_eq!(written(&longest, 257).map(|frame| frame.info.len()), Ok(313));
    assert_eq!(written(&longest, 128), Err(Errno::MSGSIZE));
    longest.truncate(201);
    assert_eq!(written(&longest, 128).map(|frame| frame.info.len()), Ok(184));
}

#[test]
fn a_frame_written_that_is_no_ax25_frame_is_einval() {
    assert_eq!(written(&[0x00], 256), Err(Errno::INVAL));
    assert_eq!(written(&[0x00, 0x84, 0x8a, 0x82], 256), Err(Errno::INVAL));
}

#[test]
fn a_response_written_is_a_frame_with_the_final_bit() {
    let rr = ControlField::S {
        kind: SupervisoryKind::Rr,
        nr: Seq::new(3, Modulus::Mod8).unwrap(),
        poll_final: PollFinal::Final(Final::Final),
    };
    let expected = Frame {
        src: id("KZ2X-1"),
        dst: id("W1AW-5"),
        via: vec![],
        control: rr,
        pid: None,
        info: Bytes::new(),
    };
    assert_eq!(written_as_data(&[&W1AW_5, &KZ2X_1_RESPONDING_LAST, &[0x71]]), Ok(expected));
}

#[test]
fn a_frame_written_whose_command_bits_agree_is_einval() {
    let both = written_as_data(&[&BEACON, &KZ2X_1_RESPONDING_LAST, &[0x03, 0xf0]]);
    assert_eq!(both, Err(Errno::INVAL));
    let neither = written_as_data(&[&BEACON_NEITHER, &KZ2X_1_LAST, &[0x03, 0xf0]]);
    assert_eq!(neither, Err(Errno::INVAL));
}

#[test]
fn an_i_frame_written_as_a_response_is_einval() {
    let response = written_as_data(&[&W1AW_5, &KZ2X_1_RESPONDING_LAST, &[0xb4, 0xf0]]);
    assert_eq!(response, Err(Errno::INVAL));
}

#[test]
fn a_frame_written_with_one_address_or_with_no_end_to_its_addresses_is_einval() {
    assert_eq!(written_as_data(&[&BEACON_LAST, &[0x03, 0xf0]]), Err(Errno::INVAL));
    let endless = written_as_data(&[&BEACON, &KZ2X_1_WRITTEN, &[0x03, 0xf0]]);
    assert_eq!(endless, Err(Errno::INVAL));
}

#[test]
fn a_frame_written_with_more_than_eight_digipeaters_is_einval() {
    let seven = KZ2X_1_WRITTEN.repeat(7);
    let eight = [&BEACON[..], &KZ2X_1_WRITTEN, &seven[..], &N0CALL_LAST, &[0x03, 0xf0]];
    assert_eq!(written_as_data(&eight).map(|frame| frame.via.len()), Ok(8));
    let nine =
        [&BEACON[..], &KZ2X_1_WRITTEN, &seven[..], &KZ2X_1_WRITTEN, &N0CALL_LAST, &[0x03, 0xf0]];
    assert_eq!(written_as_data(&nine), Err(Errno::INVAL));
}

#[test]
fn a_frame_written_without_a_control_field_or_an_i_or_ui_frame_without_a_pid_is_einval() {
    assert_eq!(written_as_data(&[&BEACON, &KZ2X_1_LAST]), Err(Errno::INVAL));
    assert_eq!(written_as_data(&[&BEACON, &KZ2X_1_LAST, &[0x03]]), Err(Errno::INVAL));
    assert_eq!(written_as_data(&[&W1AW_5_COMMANDED, &KZ2X_1_LAST, &[0xb4]]), Err(Errno::INVAL));
}

#[test]
fn an_unnumbered_frame_written_of_no_known_kind_is_einval() {
    assert_eq!(written_as_data(&[&BEACON, &KZ2X_1_LAST, &[0x07]]), Err(Errno::INVAL));
}

fn any_device() -> impl Strategy<Value = Vec<u8>> {
    vec(1..=255u8, 0..=13)
}

fn any_sockaddr_ll() -> impl Strategy<Value = SockaddrLl> {
    (
        any::<u16>(),
        any::<u16>(),
        any::<i32>(),
        any::<u16>(),
        any::<u8>(),
        any::<u8>(),
        any::<[u8; 8]>(),
    )
        .prop_map(|(family, protocol, ifindex, hatype, pkttype, halen, addr)| SockaddrLl {
            family,
            protocol,
            ifindex,
            hatype,
            pkttype,
            halen,
            addr,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_sockaddr_reads_back_as_written(device in any_device()) {
        let sockaddr = Sockaddr { device };
        prop_assert_eq!(Sockaddr::read(&sockaddr.write()), Ok(sockaddr));
    }

    #[test]
    fn any_octets_are_a_sockaddr_or_einval(octets in vec(any::<u8>(), 0..24)) {
        match Sockaddr::read(&octets) {
            Ok(sockaddr) => prop_assert!(octets.len() == 16 && sockaddr.device.len() <= 14),
            Err(errno) => prop_assert_eq!(errno, Errno::INVAL),
        }
    }

    #[test]
    fn a_sockaddr_pkt_reads_back_as_written(
        hardware in any::<u16>(),
        device in any_device(),
        protocol in any::<u16>(),
    ) {
        let sockaddr = SockaddrPkt { hardware, device, protocol };
        prop_assert_eq!(SockaddrPkt::read(&sockaddr.write()), Ok(sockaddr));
    }

    #[test]
    fn any_octets_are_a_sockaddr_pkt_or_einval(octets in vec(any::<u8>(), 0..24)) {
        match SockaddrPkt::read(&octets) {
            Ok(sockaddr) => prop_assert!(octets.len() >= 16 && sockaddr.device.len() <= 13),
            Err(errno) => prop_assert_eq!(errno, Errno::INVAL),
        }
    }

    #[test]
    fn a_sockaddr_ll_reads_back_as_written(sockaddr in any_sockaddr_ll()) {
        prop_assert_eq!(SockaddrLl::read(&sockaddr.write()), Ok(sockaddr));
    }

    #[test]
    fn any_octets_are_a_sockaddr_ll_or_einval(octets in vec(any::<u8>(), 0..32)) {
        match SockaddrLl::read(&octets) {
            Ok(_) => prop_assert!(octets.len() >= 20),
            Err(errno) => prop_assert_eq!(errno, Errno::INVAL),
        }
    }

    #[test]
    fn any_value_is_a_membership_or_einval(value in vec(any::<u8>(), 0..48)) {
        match Membership::read(&value) {
            Ok(read) => prop_assert!(value.len() >= 16 && usize::from(read.alen) <= value.len().min(40) - 8),
            Err(errno) => prop_assert_eq!(errno, Errno::INVAL),
        }
    }

    #[test]
    fn any_octets_written_are_a_frame_or_refused(octets in vec(any::<u8>(), 0..340)) {
        if let Err(errno) = written(&octets, 256) {
            prop_assert!([Errno::INVAL, Errno::OPNOTSUPP, Errno::MSGSIZE].contains(&errno));
        }
    }
}
