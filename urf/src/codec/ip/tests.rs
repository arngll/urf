// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use crate::types::ip::{Header, Ports};
use proptest::prelude::*;

use super::{Error, host_unreachable, parse};

fn tcp(ihl: u8) -> Vec<u8> {
    let mut bytes = vec![0x40 | ihl, 0x00, 0x00, 0x28, 0x00, 0x01, 0x00, 0x00, 0x40, 0x06, 0, 0];
    bytes.extend_from_slice(&[44, 88, 1, 1, 44, 88, 2, 2]);
    bytes
}

#[test]
fn a_tcp_header_says_its_addresses_its_length_and_its_ports() {
    let mut bytes = tcp(5);
    bytes.extend_from_slice(&[0x00, 0x17, 0x04, 0xD2]);
    assert_eq!(
        parse(&bytes),
        Ok(Header {
            src: Ipv4Addr::new(44, 88, 1, 1),
            dst: Ipv4Addr::new(44, 88, 2, 2),
            protocol: 6,
            length: 40,
            ports: Some(Ports { src: 23, dst: 1234 }),
        })
    );
}

#[test]
fn the_ports_are_read_past_the_options_the_header_length_counts() {
    let mut bytes = tcp(6);
    bytes.extend_from_slice(&[1, 1, 1, 0, 0x00, 0x50, 0x00, 0x16]);
    assert_eq!(parse(&bytes).map(|h| h.ports), Ok(Some(Ports { src: 80, dst: 22 })));
}

#[test]
fn a_header_whose_ports_lie_past_the_end_has_none() {
    let mut bytes = tcp(15);
    bytes.extend_from_slice(&[0, 80, 0, 22]);
    assert_eq!(parse(&bytes).map(|h| h.ports), Ok(None));
}

#[test]
fn an_icmp_header_has_no_ports() {
    let mut bytes = tcp(5);
    bytes[9] = 1;
    bytes.extend_from_slice(&[8, 0, 0, 0]);
    assert_eq!(parse(&bytes).map(|h| (h.protocol, h.ports)), Ok((1, None)));
}

#[test]
fn fewer_than_twenty_octets_are_too_short() {
    assert_eq!(parse(&tcp(5)[..19]), Err(Error::TooShort(19)));
}

#[test]
fn a_version_other_than_four_is_refused() {
    let mut bytes = tcp(5);
    bytes[0] = 0x65;
    assert_eq!(parse(&bytes), Err(Error::Version(6)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_octets_parse_or_are_refused(bytes in proptest::collection::vec(any::<u8>(), 0..80)) {
        let _ = parse(&bytes);
    }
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
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_octets_get_a_well_formed_reply_or_none(bytes in proptest::collection::vec(any::<u8>(), 0..80)) {
        if let Some(reply) = host_unreachable(Ipv4Addr::new(44, 0, 0, 1), &bytes) {
            let header = parse(&reply).unwrap();
            prop_assert_eq!(usize::from(header.length), reply.len());
            prop_assert_eq!(header.protocol, 1);
        }
    }
}
