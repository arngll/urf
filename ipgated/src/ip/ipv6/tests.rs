// SPDX-License-Identifier: ISC

use std::net::Ipv6Addr;

use proptest::prelude::*;

use super::*;

const INVOKING: [u8; 52] = [
    0x60, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x11, 0x40, 0x20, 0x01, 0x0D, 0xB8, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x20, 0x01, 0x0D, 0xB8, 0x00, 0x01, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0x04, 0xD2, 0x00, 0x07, 0x00, 0x0C, 0x00, 0x00,
    0x70, 0x69, 0x6E, 0x67,
];

const UNREACHABLE: [u8; 100] = [
    0x60, 0x00, 0x00, 0x00, 0x00, 0x3C, 0x3A, 0x40, 0xFE, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x48, 0xED, 0xFF, 0xFE, 0x96, 0x00, 0x00, 0x20, 0x01, 0x0D, 0xB8, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x01, 0x03, 0x34, 0xE5, 0x00, 0x00, 0x00, 0x00,
    0x60, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x11, 0x40, 0x20, 0x01, 0x0D, 0xB8, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x20, 0x01, 0x0D, 0xB8, 0x00, 0x01, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0x04, 0xD2, 0x00, 0x07, 0x00, 0x0C, 0x00, 0x00,
    0x70, 0x69, 0x6E, 0x67,
];

const UDP: [u8; 12] = [0x04, 0xD2, 0x00, 0x07, 0x00, 0x0C, 0x00, 0x00, 0x70, 0x69, 0x6E, 0x67];

fn at(text: &str) -> Ipv6Addr {
    text.parse().unwrap()
}

fn with(packet: &[u8], at: usize, octet: u8) -> Vec<u8> {
    let mut changed = packet.to_vec();
    changed[at] = octet;
    changed
}

fn bare(src: &str, dst: &str, next: u8, payload: usize) -> Vec<u8> {
    let length = u16::try_from(payload).unwrap().to_be_bytes();
    let mut bytes = vec![0x60, 0, 0, 0, length[0], length[1], next, 64];
    bytes.extend_from_slice(&at(src).octets());
    bytes.extend_from_slice(&at(dst).octets());
    bytes
}

#[test]
fn a_packet_is_read_to_its_upper_layer() {
    assert_eq!(
        parse(&INVOKING),
        Ok(Packet {
            src: at("2001:db8::5"),
            dst: at("2001:db8:1::9"),
            hop_limit: 64,
            protocol: 17,
            upper: &UDP,
        })
    );
}

#[test]
fn a_packet_is_written_as_it_is_read() {
    assert_eq!(write(at("2001:db8::5"), at("2001:db8:1::9"), 64, 17, &UDP), INVOKING);
}

#[test]
fn extension_headers_are_walked_to_the_upper_layer() {
    let mld = [0x8F, 0x00, 0x12, 0x34, 0x00, 0x00, 0x00, 0x00];
    let mut packet = bare("fe80::1", "ff02::16", 0, 16);
    packet[7] = 1;
    packet.extend_from_slice(&[0x3A, 0x00, 0x05, 0x02, 0x00, 0x00, 0x01, 0x00]);
    packet.extend_from_slice(&mld);
    let read = parse(&packet).unwrap();
    assert_eq!((read.protocol, read.hop_limit, read.upper), (58, 1, &mld[..]));

    let mut chained = bare("fe80::1", "fe80::2", 60, 32);
    chained.extend_from_slice(&[43, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    chained.extend_from_slice(&[17, 0, 0, 0, 0, 0, 0, 0]);
    chained.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
    let read = parse(&chained).unwrap();
    assert_eq!((read.protocol, read.upper), (17, &[0u8; 8][..]));
}

#[test]
fn a_first_fragment_is_walked_and_a_later_one_is_not() {
    let mut first = bare("2001:db8::5", "2001:db8::9", 44, 12);
    first.extend_from_slice(&[17, 0, 0x00, 0x01, 0, 0, 0, 7, 1, 2, 3, 4]);
    let read = parse(&first).unwrap();
    assert_eq!((read.protocol, read.upper), (17, &[1u8, 2, 3, 4][..]));

    let mut later = bare("2001:db8::5", "2001:db8::9", 44, 12);
    later.extend_from_slice(&[17, 0, 0x00, 0x08, 0, 0, 0, 7, 1, 2, 3, 4]);
    let read = parse(&later).unwrap();
    assert_eq!((read.protocol, read.upper.len()), (44, 12));
}

#[test]
fn the_payload_ends_where_its_length_says() {
    let mut padded = INVOKING.to_vec();
    padded.extend_from_slice(&[0xAA, 0xBB]);
    assert_eq!(parse(&padded).unwrap().upper, &UDP);
}

#[test]
fn what_is_no_ipv6_packet_is_refused() {
    assert_eq!(parse(&with(&INVOKING, 0, 0x45)), Err(Error::Version(4)));
    assert_eq!(parse(&INVOKING[..39]), Err(Error::TooShort(39)));
    assert_eq!(parse(&INVOKING[..51]), Err(Error::TooShort(51)));
    let mut cut = bare("fe80::1", "ff02::16", 0, 4);
    cut.extend_from_slice(&[0x3A, 0x00, 0x05, 0x02]);
    assert_eq!(parse(&cut), Err(Error::TooShort(44)));
}

#[test]
fn an_unreachable_address_is_answered_from_the_next_hop() {
    assert_eq!(
        address_unreachable(at("fe80::48:edff:fe96:0"), &INVOKING),
        Some(UNREACHABLE.to_vec())
    );
    let error = parse(&UNREACHABLE).unwrap();
    assert!(error.sums());
    assert!(!parse(&with(&UNREACHABLE, 43, 0xE6)).unwrap().sums());
}

#[test]
fn a_packet_too_big_for_the_next_hop_is_answered_as_rfc_4443_has_it() {
    let mut expected = UNREACHABLE;
    expected[40..48].copy_from_slice(&[0x02, 0x00, 0x2E, 0xD4, 0x00, 0x00, 0x05, 0x14]);
    let answer = packet_too_big(at("fe80::48:edff:fe96:0"), &INVOKING, 1300);
    assert_eq!(answer, Some(expected.to_vec()));
    assert!(parse(&expected).unwrap().sums());
}

#[test]
fn a_size_below_the_minimum_mtu_is_not_told() {
    let hop = at("fe80::1");
    assert!(packet_too_big(hop, &INVOKING, 1280).is_some());
    assert_eq!(packet_too_big(hop, &INVOKING, 1279), None);
}

#[test]
fn an_error_quotes_no_more_than_fits_the_minimum_mtu() {
    let big = write(at("2001:db8::5"), at("2001:db8:1::9"), 64, 17, &[0; 1452]);
    let error = address_unreachable(at("fe80::1"), &big).unwrap();
    assert_eq!(error.len(), 1280);
    assert_eq!(&error[48..], &big[..1232]);
}

#[test]
fn what_rfc_4443_excludes_is_not_answered() {
    let hop = at("fe80::1");
    let to_group = write(at("2001:db8::5"), at("ff02::1"), 64, 17, &UDP);
    let from_nobody = write(at("::"), at("2001:db8::9"), 64, 17, &UDP);
    let from_group = write(at("ff02::1"), at("2001:db8::9"), 64, 17, &UDP);
    let error = write(at("2001:db8::5"), at("2001:db8::9"), 64, 58, &[1, 3, 0, 0, 0, 0, 0, 0]);
    let redirect = write(at("2001:db8::5"), at("2001:db8::9"), 64, 58, &[137, 0, 0, 0]);
    for packet in [to_group, from_nobody, from_group, error, redirect] {
        assert_eq!(address_unreachable(hop, &packet), None);
        assert_eq!(packet_too_big(hop, &packet, 1300), None);
    }
    let echo = write(at("2001:db8::5"), at("2001:db8::9"), 64, 58, &[128, 0, 0, 0, 0, 1, 0, 1]);
    assert!(address_unreachable(hop, &echo).is_some());
    assert_eq!(address_unreachable(hop, &INVOKING[..20]), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_packet_parses_back(
        src in any::<u128>(),
        dst in any::<u128>(),
        hop_limit in any::<u8>(),
        protocol in any::<u8>().prop_filter("no extension header", |p| ![0, 43, 44, 51, 60].contains(p)),
        upper in proptest::collection::vec(any::<u8>(), 0..300),
    ) {
        let (src, dst) = (Ipv6Addr::from(src), Ipv6Addr::from(dst));
        let bytes = write(src, dst, hop_limit, protocol, &upper);
        prop_assert_eq!(parse(&bytes), Ok(Packet { src, dst, hop_limit, protocol, upper: &upper }));
    }

    #[test]
    fn any_bytes_parse_or_are_refused(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        if let Ok(packet) = parse(&bytes) {
            prop_assert!(packet.upper.len() <= bytes.len() - 40);
        }
        if let Some(error) = address_unreachable(Ipv6Addr::LOCALHOST, &bytes) {
            let read = parse(&error).unwrap();
            prop_assert_eq!((read.protocol, &read.upper[..2]), (58, &[1u8, 3][..]));
            prop_assert!(read.sums());
        }
    }
}

const FLOWING: [u8; 48] = [
    0x6B, 0x8A, 0xBC, 0xDE, 0x00, 0x08, 0x00, 0x01, 0xFE, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xFF, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x16, 0x3A, 0x00, 0x05, 0x02, 0x00, 0x00, 0x01, 0x00,
];

fn flowing() -> Header {
    Header {
        traffic_class: 0xB8,
        flow_label: FlowLabel::new(0xA_BCDE).unwrap(),
        next_header: 0,
        hop_limit: 1,
        src: at("fe80::1"),
        dst: at("ff02::16"),
    }
}

#[test]
fn the_fixed_header_is_read_with_its_class_label_and_next_header() {
    assert_eq!(header(&FLOWING), Ok((flowing(), &FLOWING[40..])));
    assert_eq!(write_header(&flowing(), &FLOWING[40..]), FLOWING);
}

#[test]
fn a_flow_label_is_twenty_bits() {
    assert_eq!(FlowLabel::new(0xF_FFFF).map(FlowLabel::get), Some(0xF_FFFF));
    assert_eq!(FlowLabel::new(0x10_0000), None);
}

#[test]
fn what_has_no_fixed_header_is_refused() {
    assert_eq!(header(&with(&FLOWING, 0, 0x4B)), Err(Error::Version(4)));
    assert_eq!(header(&FLOWING[..47]), Err(Error::TooShort(47)));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_fixed_header_parses_back(
        traffic_class in any::<u8>(),
        label in 0..0x10_0000u32,
        next_header in any::<u8>(),
        hop_limit in any::<u8>(),
        src in any::<u128>(),
        dst in any::<u128>(),
        payload in proptest::collection::vec(any::<u8>(), 0..300),
    ) {
        let flow_label = FlowLabel::new(label).unwrap();
        let (src, dst) = (Ipv6Addr::from(src), Ipv6Addr::from(dst));
        let fixed = Header { traffic_class, flow_label, next_header, hop_limit, src, dst };
        let bytes = write_header(&fixed, &payload);
        prop_assert_eq!(header(&bytes), Ok((fixed, &payload[..])));
    }

    #[test]
    fn any_bytes_have_a_fixed_header_or_are_refused(bytes in proptest::collection::vec(any::<u8>(), 0..120)) {
        if let Ok((fixed, payload)) = header(&bytes) {
            prop_assert_eq!(write_header(&fixed, payload), bytes[..40 + payload.len()].to_vec());
        }
    }
}
