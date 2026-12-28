// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use proptest::prelude::*;
use urf::ip::parse;

use super::{fragmentation_needed, host_unreachable, is_ipv4};

pub(crate) fn sealed(src: &str, dst: &str, hop_limit: u8, message: &[u8]) -> Vec<u8> {
    let at = |text: &str| text.parse::<std::net::Ipv6Addr>().unwrap();
    let (src, dst) = (at(src).octets(), at(dst).octets());
    let length = u32::try_from(message.len()).unwrap().to_be_bytes();
    let mut summed = [&src[..], &dst[..], &length[..], &[0, 0, 0, 58], message].concat();
    if summed.len() % 2 == 1 {
        summed.push(0);
    }
    let mut sum: u32 = summed.chunks(2).map(|w| u32::from(w[0]) << 8 | u32::from(w[1])).sum();
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    let mut message = message.to_vec();
    message[2..4].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    let payload = u16::try_from(message.len()).unwrap().to_be_bytes();
    [&[0x60, 0, 0, 0, payload[0], payload[1], 58, hop_limit][..], &src, &dst, &message].concat()
}

const UDP_TO_44_1_2_3: [u8; 29] = [
    0x45, 0x00, 0x00, 0x1D, 0x00, 0x01, 0x00, 0x00, 0x40, 0x11, 0x12, 0x34, 44, 0, 0, 5, 44, 1, 2,
    3, 0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00, b'x',
];

#[test]
fn an_unreachable_host_is_answered_as_rfc_792_has_it() {
    let expected = [
        0x45, 0x00, 0x00, 0x38, 0x00, 0x00, 0x00, 0x00, 0x40, 0x01, 0x22, 0xC0, 0x2C, 0x00, 0x00,
        0x01, 0x2C, 0x00, 0x00, 0x05, 0x03, 0x01, 0xDB, 0x1A, 0x00, 0x00, 0x00, 0x00, 0x45, 0x00,
        0x00, 0x1D, 0x00, 0x01, 0x00, 0x00, 0x40, 0x11, 0x12, 0x34, 0x2C, 0x00, 0x00, 0x05, 0x2C,
        0x01, 0x02, 0x03, 0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00,
    ];
    let from = Ipv4Addr::new(44, 0, 0, 1);
    assert_eq!(host_unreachable(from, &UDP_TO_44_1_2_3), Some(expected.to_vec()));
}

fn unfragmented() -> [u8; 29] {
    let mut packet = UDP_TO_44_1_2_3;
    packet[6] = 0x40;
    packet
}

#[test]
fn a_packet_too_long_for_the_next_hop_is_answered_as_rfc_1191_has_it() {
    let expected = [
        0x45, 0x00, 0x00, 0x38, 0x00, 0x00, 0x00, 0x00, 0x40, 0x01, 0x22, 0xC0, 0x2C, 0x00, 0x00,
        0x01, 0x2C, 0x00, 0x00, 0x05, 0x03, 0x04, 0x9A, 0x79, 0x00, 0x00, 0x00, 0x9E, 0x45, 0x00,
        0x00, 0x1D, 0x00, 0x01, 0x40, 0x00, 0x40, 0x11, 0x12, 0x34, 0x2C, 0x00, 0x00, 0x05, 0x2C,
        0x01, 0x02, 0x03, 0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00,
    ];
    let from = Ipv4Addr::new(44, 0, 0, 1);
    assert_eq!(fragmentation_needed(from, &unfragmented(), 158), Some(expected.to_vec()));
}

#[test]
fn a_packet_that_may_be_fragmented_is_not_told_that_it_is_too_long() {
    let from = Ipv4Addr::new(44, 0, 0, 1);
    assert_eq!(fragmentation_needed(from, &UDP_TO_44_1_2_3, 158), None);
    assert_eq!(fragmentation_needed(from, &unfragmented()[..19], 158), None);
    assert_eq!(fragmentation_needed(from, &[], 158), None);
}

#[test]
fn a_packet_from_what_is_not_one_host_gets_no_reply() {
    let from = Ipv4Addr::new(44, 0, 0, 1);
    for src in [[0, 0, 0, 0], [127, 0, 0, 1], [224, 0, 0, 9], [240, 0, 0, 1], [255; 4]] {
        let mut packet = unfragmented();
        packet[12..16].copy_from_slice(&src);
        assert_eq!(host_unreachable(from, &packet), None, "{src:?}");
        assert_eq!(fragmentation_needed(from, &packet, 158), None, "{src:?}");
    }
}

#[test]
fn a_packet_is_ipv4_if_its_first_four_bits_are_4() {
    assert!(is_ipv4(&UDP_TO_44_1_2_3));
    assert!(is_ipv4(&[0x4F]));
    assert!(!is_ipv4(&[0x60, 0, 0, 0]));
    assert!(!is_ipv4(&[0x54]));
    assert!(!is_ipv4(&[]));
}

#[test]
fn a_packet_shorter_than_its_header_gets_no_reply() {
    assert_eq!(host_unreachable(Ipv4Addr::new(44, 0, 0, 1), &UDP_TO_44_1_2_3[..19]), None);
}

#[test]
fn an_icmp_error_a_broadcast_or_a_later_fragment_gets_no_reply() {
    let from = Ipv4Addr::new(44, 0, 0, 1);
    let altered = |at: usize, value: u8| {
        let mut packet = UDP_TO_44_1_2_3;
        packet[at] = value;
        packet
    };
    let mut icmp_error = altered(9, 1);
    icmp_error[20] = 3;
    assert_eq!(host_unreachable(from, &icmp_error), None, "an ICMP error");
    let mut echo = altered(9, 1);
    echo[20] = 8;
    assert!(host_unreachable(from, &echo).is_some(), "an echo request is answered");
    let mut broadcast = UDP_TO_44_1_2_3;
    broadcast[16..20].copy_from_slice(&[255, 255, 255, 255]);
    assert_eq!(host_unreachable(from, &broadcast), None, "a broadcast");
    let mut multicast = UDP_TO_44_1_2_3;
    multicast[16..20].copy_from_slice(&[224, 0, 0, 9]);
    assert_eq!(host_unreachable(from, &multicast), None, "a multicast");
    assert_eq!(host_unreachable(from, &altered(7, 1)), None, "a later fragment");
    for mut packet in [icmp_error, broadcast, multicast, altered(7, 1)] {
        packet[6] = 0x40;
        assert_eq!(fragmentation_needed(from, &packet, 158), None, "{packet:?}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_octets_get_a_well_formed_reply_or_none(
        bytes in proptest::collection::vec(any::<u8>(), 0..80),
        largest in any::<usize>(),
    ) {
        let from = Ipv4Addr::new(44, 0, 0, 1);
        let replies = [host_unreachable(from, &bytes), fragmentation_needed(from, &bytes, largest)];
        for reply in replies.into_iter().flatten() {
            let header = parse(&reply).unwrap();
            prop_assert_eq!(usize::from(header.length), reply.len());
            prop_assert_eq!(header.protocol, 1);
        }
    }
}
