// SPDX-License-Identifier: ISC

use std::net::Ipv6Addr;

use proptest::prelude::*;
use smoltcp::wire::{
    Ieee802154Address, IpProtocol, SixlowpanIphcPacket, SixlowpanIphcRepr, SixlowpanNextHeader,
};
use urf::codec::ipv6::{self, FlowLabel, Header};
use urf::types::arngll::{Address, Group};
use urf::wire::arngll::Destination;

use super::*;

const ECHO: [u8; 8] = [128, 0, 0, 0, 0, 1, 0, 1];

fn at(text: &str) -> Ipv6Addr {
    text.parse().unwrap()
}

fn ham(callsign: &str) -> Address {
    Address::parse(callsign).unwrap()
}

fn kz2x_at() -> Ipv6Addr {
    at("fe80::48:edff:fe96:0")
}

fn n6drc_at() -> Ipv6Addr {
    at("fe80::5c:acff:fe70:f800")
}

fn to_n6drc() -> Destination {
    Destination::Station(ham("N6DRC"))
}

fn plain(next_header: u8, hop_limit: u8, src: Ipv6Addr, dst: Ipv6Addr) -> Header {
    Header {
        traffic_class: 0,
        flow_label: FlowLabel::new(0).unwrap(),
        next_header,
        hop_limit,
        src,
        dst,
    }
}

fn compressed(head: &[u8]) -> Vec<u8> {
    [head, &ECHO].concat()
}

fn both_ways(header: &Header, destination: Destination, expected: &[u8]) {
    assert_eq!(compress(header, &ECHO, ham("KZ2X"), destination), expected);
    assert_eq!(
        decompress(expected, ham("KZ2X"), destination),
        Ok(ipv6::write_header(header, &ECHO))
    );
}

#[test]
fn link_local_addresses_of_both_stations_are_elided() {
    let header = plain(58, 64, kz2x_at(), n6drc_at());
    both_ways(&header, to_n6drc(), &compressed(&[0x7A, 0x33, 0x3A]));
}

#[test]
fn global_addresses_and_a_flow_label_go_inline() {
    let header = Header {
        flow_label: FlowLabel::new(0x1_2345).unwrap(),
        ..plain(17, 63, at("2001:db8::1"), at("2001:db8::9"))
    };
    let head = [
        &[0x68, 0x00, 0x01, 0x23, 0x45, 0x11, 0x3F][..],
        &at("2001:db8::1").octets(),
        &at("2001:db8::9").octets(),
    ]
    .concat();
    both_ways(&header, to_n6drc(), &compressed(&head));
}

#[test]
fn the_traffic_class_goes_ecn_first_with_or_without_a_label() {
    let both = Header {
        traffic_class: 0xB9,
        flow_label: FlowLabel::new(0xA_BCDE).unwrap(),
        ..plain(17, 64, kz2x_at(), n6drc_at())
    };
    both_ways(&both, to_n6drc(), &compressed(&[0x62, 0x33, 0x6E, 0x0A, 0xBC, 0xDE, 0x11]));
    let class = Header { traffic_class: 0xB8, ..plain(17, 64, kz2x_at(), n6drc_at()) };
    both_ways(&class, to_n6drc(), &compressed(&[0x72, 0x33, 0x2E, 0x11]));
}

#[test]
fn all_nodes_takes_one_octet_from_an_elided_source() {
    let header = plain(58, 255, kz2x_at(), at("ff02::1"));
    let all = Destination::Group(Group::Ipv6([0, 0, 0, 0, 0, 0, 1]));
    both_ways(&header, all, &compressed(&[0x7B, 0x3B, 0x3A, 0x01]));
}

#[test]
fn a_solicited_node_group_takes_six_octets() {
    let group = Destination::Group(Group::Ipv6([0, 0, 1, 0xFF, 0, 0, 9]));
    let header = plain(58, 255, at("2001:db8::1"), at("ff02::1:ff00:9"));
    let head = [
        &[0x7B, 0x09, 0x3A][..],
        &at("2001:db8::1").octets(),
        &[0x02, 0x01, 0xFF, 0x00, 0x00, 0x09],
    ]
    .concat();
    both_ways(&header, group, &compressed(&head));
    let checking = plain(58, 255, at("::"), at("ff02::1:ff00:9"));
    both_ways(
        &checking,
        group,
        &compressed(&[0x7B, 0x49, 0x3A, 0x02, 0x01, 0xFF, 0x00, 0x00, 0x09]),
    );
}

#[test]
fn other_link_local_identifiers_go_in_sixty_four_or_sixteen_bits() {
    let sixteen = plain(58, 64, at("fe80::ff:fe00:1234"), n6drc_at());
    both_ways(&sixteen, to_n6drc(), &compressed(&[0x7A, 0x23, 0x3A, 0x12, 0x34]));
    let sixty_four = plain(58, 64, at("fe80::1"), n6drc_at());
    both_ways(&sixty_four, to_n6drc(), &compressed(&[0x7A, 0x13, 0x3A, 0, 0, 0, 0, 0, 0, 0, 1]));
    let outside = plain(58, 64, at("fe80:0:0:1::5"), n6drc_at());
    let head = [&[0x7A, 0x03, 0x3A][..], &at("fe80:0:0:1::5").octets()].concat();
    both_ways(&outside, to_n6drc(), &compressed(&head));
}

#[test]
fn a_station_with_no_arnce_form_has_its_address_carried() {
    let long = ham("VI2BMARC50-X");
    let header = plain(58, 64, kz2x_at(), n6drc_at());
    let to_long = Destination::Station(long);
    let head = [&[0x7A, 0x31, 0x3A][..], &n6drc_at().octets()[8..]].concat();
    assert_eq!(compress(&header, &ECHO, ham("KZ2X"), to_long), compressed(&head));
    assert_eq!(
        decompress(&compressed(&[0x7A, 0x33, 0x3A]), ham("KZ2X"), to_long),
        Err(Error::NoForm)
    );
    assert_eq!(decompress(&compressed(&[0x7A, 0x33, 0x3A]), long, to_n6drc()), Err(Error::NoForm));
}

#[test]
fn what_needs_a_context_or_is_reserved_is_refused() {
    let all = Destination::Group(Group::Ipv6([0, 0, 0, 0, 0, 0, 1]));
    let read = |head: &[u8], destination| decompress(&compressed(head), ham("KZ2X"), destination);
    assert_eq!(read(&[0x7A, 0xB3, 0x3A], to_n6drc()), Err(Error::Context));
    assert_eq!(read(&[0x7A, 0x53, 0x3A], to_n6drc()), Err(Error::Context));
    assert_eq!(read(&[0x7A, 0x37, 0x3A], to_n6drc()), Err(Error::Context));
    assert_eq!(read(&[0x7A, 0x3D, 0x3A], to_n6drc()), Err(Error::Context));
    assert_eq!(read(&[0x7A, 0x33, 0x3A], all), Err(Error::NoForm));
    assert_eq!(read(&[0x41, 0x33, 0x3A], to_n6drc()), Err(Error::Dispatch(0x41)));
    assert_eq!(decompress(&[0x7A], ham("KZ2X"), to_n6drc()), Err(Error::TooShort(1)));
    assert_eq!(
        decompress(&[0x7A, 0x00, 0x3A, 0x20], ham("KZ2X"), to_n6drc()),
        Err(Error::TooShort(4))
    );
}

fn extended(station: &str) -> Ieee802154Address {
    Ieee802154Address::Extended(ham(station).ham_addr().eui64().unwrap().octets())
}

#[test]
fn smoltcp_reads_what_we_compress() {
    let cases = [
        (plain(58, 64, kz2x_at(), n6drc_at()), to_n6drc()),
        (plain(17, 63, at("2001:db8::1"), at("2001:db8::9")), to_n6drc()),
        (
            plain(58, 255, at("2001:db8::1"), at("ff02::1:ff00:9")),
            Destination::Group(Group::Ipv6([0, 0, 1, 0xFF, 0, 0, 9])),
        ),
        (plain(58, 64, at("fe80::ff:fe00:1234"), n6drc_at()), to_n6drc()),
        (Header { traffic_class: 0xB8, ..plain(17, 64, kz2x_at(), n6drc_at()) }, to_n6drc()),
    ];
    for (header, destination) in cases {
        let ours = compress(&header, &ECHO, ham("KZ2X"), destination);
        let packet = SixlowpanIphcPacket::new_checked(&ours[..]).unwrap();
        let read =
            SixlowpanIphcRepr::parse(&packet, Some(extended("KZ2X")), Some(extended("N6DRC")), &[])
                .unwrap();
        assert_eq!(
            (read.src_addr, read.dst_addr, read.hop_limit),
            (header.src, header.dst, header.hop_limit)
        );
        let protocol = IpProtocol::from(header.next_header);
        assert_eq!(read.next_header, SixlowpanNextHeader::Uncompressed(protocol));
        assert_eq!(&ours[packet.header_len()..], &ECHO);
    }
}

#[test]
fn we_read_what_smoltcp_compresses() {
    let cases = [
        (kz2x_at(), n6drc_at(), 64),
        (at("2001:db8::1"), at("ff02::1:ff00:9"), 255),
        (at("fe80::1"), at("2001:db8::9"), 7),
    ];
    for (src, dst, hop_limit) in cases {
        let repr = SixlowpanIphcRepr {
            src_addr: src,
            ll_src_addr: Some(extended("KZ2X")),
            dst_addr: dst,
            ll_dst_addr: Some(extended("N6DRC")),
            next_header: SixlowpanNextHeader::Uncompressed(IpProtocol::Icmpv6),
            hop_limit,
            ecn: None,
            dscp: None,
            flow_label: None,
        };
        let mut theirs = vec![0; repr.buffer_len()];
        repr.emit(&mut SixlowpanIphcPacket::new_unchecked(&mut theirs[..]));
        theirs.extend_from_slice(&ECHO);
        let header = plain(58, hop_limit, src, dst);
        let destination = if dst.is_multicast() {
            Destination::Group(Group::Ipv6([0, 0, 1, 0xFF, 0, 0, 9]))
        } else {
            to_n6drc()
        };
        assert_eq!(
            decompress(&theirs, ham("KZ2X"), destination),
            Ok(ipv6::write_header(&header, &ECHO))
        );
    }
}

fn address() -> impl Strategy<Value = Ipv6Addr> {
    prop_oneof![
        Just(kz2x_at()),
        Just(n6drc_at()),
        Just(at("::")),
        any::<u64>().prop_map(|iid| Ipv6Addr::from(0xFE80_u128 << 112 | u128::from(iid))),
        any::<u16>()
            .prop_map(|low| Ipv6Addr::from(0xFE80_u128 << 112 | 0xFF_FE00_0000 | u128::from(low))),
        any::<u8>().prop_map(|low| Ipv6Addr::from(0xFF02_u128 << 112 | u128::from(low))),
        (any::<u8>(), any::<u32>()).prop_map(|(scope, low)| Ipv6Addr::from(
            0xFF00_u128 << 112 | u128::from(scope) << 112 | u128::from(low & 0xFF_FFFF)
        )),
        any::<u128>().prop_map(Ipv6Addr::from),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_header_compressed_decompresses_to_itself(
        traffic_class in any::<u8>(),
        label in prop_oneof![Just(0u32), 0..0x10_0000u32],
        next_header in any::<u8>(),
        hop_limit in prop_oneof![Just(1u8), Just(64u8), Just(255u8), any::<u8>()],
        src in address().prop_filter("a source is no group", |src| !src.is_multicast()),
        dst in address().prop_filter("a destination is specified", |dst| !dst.is_unspecified()),
        payload in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let flow_label = FlowLabel::new(label).unwrap();
        let header = Header { traffic_class, flow_label, next_header, hop_limit, src, dst };
        let destination = if dst.is_multicast() { Destination::AllStations } else { to_n6drc() };
        let frame = compress(&header, &payload, ham("KZ2X"), destination);
        prop_assert_eq!(decompress(&frame, ham("KZ2X"), destination), Ok(ipv6::write_header(&header, &payload)));
    }

    #[test]
    fn any_frame_decompresses_or_is_refused(frame in proptest::collection::vec(any::<u8>(), 0..80)) {
        if let Ok(packet) = decompress(&frame, ham("KZ2X"), to_n6drc()) {
            prop_assert!(ipv6::header(&packet).is_ok());
        }
    }
}

fn udp(src_port: u16, dst_port: u16, checksum: u16, data: &[u8]) -> Vec<u8> {
    let length = u16::try_from(8 + data.len()).unwrap();
    let fields = [src_port, dst_port, length, checksum];
    [&fields.map(u16::to_be_bytes).concat()[..], data].concat()
}

fn udp_header() -> Header {
    plain(17, 64, kz2x_at(), n6drc_at())
}

fn udp_both_ways(datagram: &[u8], expected: &[u8]) {
    assert_eq!(compress(&udp_header(), datagram, ham("KZ2X"), to_n6drc()), expected);
    let whole = ipv6::write_header(&udp_header(), datagram);
    assert_eq!(decompress(expected, ham("KZ2X"), to_n6drc()), Ok(whole));
}

#[test]
fn udp_ports_in_the_four_bit_range_take_one_octet_between_them() {
    let expected = [0x7E, 0x33, 0xF3, 0x12, 0xAB, 0xCD, b'h', b'i'];
    udp_both_ways(&udp(0xF0B1, 0xF0B2, 0xABCD, b"hi"), &expected);
}

#[test]
fn a_udp_port_in_the_eight_bit_range_takes_one_octet() {
    let to = [0x7E, 0x33, 0xF1, 0x04, 0xD2, 0xAB, 0xAB, 0xCD, b'h', b'i'];
    udp_both_ways(&udp(1234, 0xF0AB, 0xABCD, b"hi"), &to);
    let from = [0x7E, 0x33, 0xF2, 0x12, 0x00, 0x35, 0xAB, 0xCD, b'h', b'i'];
    udp_both_ways(&udp(0xF012, 53, 0xABCD, b"hi"), &from);
    let neither = [0x7E, 0x33, 0xF0, 0x04, 0xD2, 0x00, 0x35, 0xAB, 0xCD, b'h', b'i'];
    udp_both_ways(&udp(1234, 53, 0xABCD, b"hi"), &neither);
}

#[test]
fn an_elided_udp_checksum_is_worked_out() {
    let frame = [0x7E, 0x33, 0xF7, 0x12, b'h', b'i'];
    let whole = ipv6::write_header(&udp_header(), &udp(0xF0B1, 0xF0B2, 0x285E, b"hi"));
    assert_eq!(decompress(&frame, ham("KZ2X"), to_n6drc()), Ok(whole));
}

#[test]
fn a_udp_datagram_whose_length_disagrees_goes_uncompressed() {
    let mut datagram = udp(0xF0B1, 0xF0B2, 0xABCD, b"hi");
    datagram[5] = 99;
    let expected = [&[0x7A, 0x33, 0x11][..], &datagram].concat();
    assert_eq!(compress(&udp_header(), &datagram, ham("KZ2X"), to_n6drc()), expected);
}

#[test]
fn other_next_headers_compressed_or_a_cut_udp_header_are_refused() {
    let read = |frame: &[u8]| decompress(frame, ham("KZ2X"), to_n6drc());
    assert_eq!(read(&[0x7E, 0x33, 0xE0, 0x11, 0x00]), Err(Error::NextHeader));
    assert_eq!(read(&[0x7E, 0x33, 0xF0, 0x04]), Err(Error::TooShort(4)));
    assert_eq!(read(&[0x7E, 0x33]), Err(Error::TooShort(2)));
}

#[test]
fn smoltcp_reads_our_udp_compression() {
    for (src_port, dst_port) in [(1234, 0xF0AB), (0xF012, 53), (1234, 53)] {
        let datagram = udp(src_port, dst_port, 0xABCD, b"hi");
        let ours = compress(&udp_header(), &datagram, ham("KZ2X"), to_n6drc());
        let read = smoltcp::wire::SixlowpanUdpNhcPacket::new_checked(&ours[2..]).unwrap();
        assert_eq!(
            (read.src_port(), read.dst_port(), read.checksum()),
            (src_port, dst_port, Some(0xABCD))
        );
        assert_eq!(read.payload(), b"hi");
    }
}

#[test]
fn we_read_smoltcps_udp_compression() {
    for (src_port, dst_port) in [(1234, 0xF0AB), (0xF012, 53), (1234, 53)] {
        let repr =
            smoltcp::wire::SixlowpanUdpNhcRepr(smoltcp::wire::UdpRepr { src_port, dst_port });
        let mut theirs = vec![0; repr.header_len() + 2];
        let mut packet = smoltcp::wire::SixlowpanUdpNhcPacket::new_unchecked(&mut theirs[..]);
        let caps = smoltcp::phy::ChecksumCapabilities::default();
        repr.emit(&mut packet, &kz2x_at(), &n6drc_at(), 2, |out| out.copy_from_slice(b"hi"), &caps);
        let checksum = smoltcp::wire::SixlowpanUdpNhcPacket::new_checked(&theirs[..])
            .unwrap()
            .checksum()
            .unwrap();
        let frame = [&[0x7E, 0x33][..], &theirs].concat();
        let whole = ipv6::write_header(&udp_header(), &udp(src_port, dst_port, checksum, b"hi"));
        assert_eq!(decompress(&frame, ham("KZ2X"), to_n6drc()), Ok(whole));
    }
}

fn port() -> impl Strategy<Value = u16> {
    prop_oneof![0xF0B0..=0xF0BFu16, 0xF000..=0xF0FFu16, any::<u16>()]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_udp_datagram_compressed_decompresses_to_itself(
        src_port in port(),
        dst_port in port(),
        checksum in any::<u16>(),
        data in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        let datagram = udp(src_port, dst_port, checksum, &data);
        let frame = compress(&udp_header(), &datagram, ham("KZ2X"), to_n6drc());
        prop_assert_eq!(frame[0] & 0x04, 0x04);
        let whole = ipv6::write_header(&udp_header(), &datagram);
        prop_assert_eq!(decompress(&frame, ham("KZ2X"), to_n6drc()), Ok(whole));
    }
}
