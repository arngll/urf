// SPDX-License-Identifier: ISC

use std::net::Ipv6Addr;

use proptest::prelude::*;

use super::*;
use crate::codec::ipv6;
use crate::codec::strategy::sealed;

const SOLICITATION: [u8; 80] = [
    0x60, 0x00, 0x00, 0x00, 0x00, 0x28, 0x3A, 0xFF, 0xFE, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x5C, 0xAC, 0xFF, 0xFE, 0x70, 0xF8, 0x00, 0xFF, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x01, 0xFF, 0x00, 0x00, 0x01, 0x87, 0x00, 0xDB, 0xE7, 0x00, 0x00, 0x00, 0x00,
    0x20, 0x01, 0x0D, 0xB8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x01, 0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

const ADVERTISEMENT: [u8; 80] = [
    0x60, 0x00, 0x00, 0x00, 0x00, 0x28, 0x3A, 0xFF, 0x20, 0x01, 0x0D, 0xB8, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xFE, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x5C, 0xAC, 0xFF, 0xFE, 0x70, 0xF8, 0x00, 0x88, 0x00, 0x38, 0xEA, 0x60, 0x00, 0x00, 0x00,
    0x20, 0x01, 0x0D, 0xB8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x02, 0x02, 0x48, 0xED, 0x96, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

fn at(text: &str) -> Ipv6Addr {
    text.parse().unwrap()
}

fn station(callsign: &str) -> Address {
    Address::parse(callsign).unwrap()
}

fn n6drc_at() -> Ipv6Addr {
    at("fe80::5c:acff:fe70:f800")
}

fn read(bytes: &[u8]) -> Result<Option<Message>, Error> {
    parse(&ipv6::parse(bytes).unwrap())
}

fn solicitation_of(target: &str, options: &[u8]) -> Vec<u8> {
    [&[135, 0, 0, 0, 0, 0, 0, 0][..], &at(target).octets(), options].concat()
}

fn solicited_node(target: Ipv6Addr) -> Ipv6Addr {
    Ipv6Addr::from(0xFF02_0000_0000_0000_0000_0001_FF00_0000 | (u128::from(target) & 0xFF_FFFF))
}

fn message() -> impl Strategy<Value = (Ipv6Addr, Ipv6Addr, Message)> {
    let link = proptest::option::of("[A-Z0-9/-]{1,12}".prop_map(|c| station(&c)));
    let target =
        any::<u64>().prop_map(|low| Ipv6Addr::from(0x2001_0DB8_u128 << 96 | u128::from(low)));
    let src = any::<u64>().prop_map(|iid| Ipv6Addr::from(0xFE80_u128 << 112 | u128::from(iid)));
    (target, link, src, any::<[bool; 4]>()).prop_map(
        |(target, link, src, [kind, router, solicited, overrides])| {
            if kind {
                (src, solicited_node(target), Message::Solicitation(Solicitation { target, link }))
            } else {
                let advertisement = Advertisement { target, router, solicited, overrides, link };
                (target, src, Message::Advertisement(advertisement))
            }
        },
    )
}

#[test]
fn a_solicitation_to_the_targets_group_is_written_and_read() {
    let message = Message::Solicitation(Solicitation {
        target: at("2001:db8::1"),
        link: Some(station("N6DRC")),
    });
    assert_eq!(write(n6drc_at(), at("ff02::1:ff00:1"), &message), SOLICITATION);
    assert_eq!(read(&SOLICITATION), Ok(Some(message)));
}

#[test]
fn an_advertisement_in_reply_is_written_and_read() {
    let message = Message::Advertisement(Advertisement {
        target: at("2001:db8::1"),
        router: false,
        solicited: true,
        overrides: true,
        link: Some(station("KZ2X")),
    });
    assert_eq!(write(at("2001:db8::1"), n6drc_at(), &message), ADVERTISEMENT);
    assert_eq!(read(&ADVERTISEMENT), Ok(Some(message)));
}

#[test]
fn other_packets_are_not_neighbor_discovery() {
    let echo = sealed("fe80::1", "fe80::2", 64, &[128, 0, 0, 0, 0, 1, 0, 1]);
    assert_eq!(read(&echo), Ok(None));
    let udp = ipv6::write(at("fe80::1"), at("fe80::2"), 255, 17, &[0; 8]);
    assert_eq!(read(&udp), Ok(None));
}

#[test]
fn unknown_options_are_passed_over() {
    let options = [&[14, 1, 1, 2, 3, 4, 5, 6][..], &SOLICITATION[64..]].concat();
    let packet =
        sealed("fe80::1", "ff02::1:ff00:1", 255, &solicitation_of("2001:db8::1", &options));
    let expected = Solicitation { target: at("2001:db8::1"), link: Some(station("N6DRC")) };
    assert_eq!(read(&packet), Ok(Some(Message::Solicitation(expected))));
}

#[test]
fn a_message_rfc_4861_says_to_discard_is_refused() {
    let plain = solicitation_of("2001:db8::1", &[]);
    let hopped = sealed("fe80::1", "ff02::1:ff00:1", 254, &plain);
    assert_eq!(read(&hopped), Err(Error::HopLimit(254)));
    let mut damaged = sealed("fe80::1", "ff02::1:ff00:1", 255, &plain);
    damaged[60] ^= 0x01;
    assert_eq!(read(&damaged), Err(Error::Checksum));
    let mut coded = plain.clone();
    coded[1] = 1;
    assert_eq!(read(&sealed("fe80::1", "ff02::1:ff00:1", 255, &coded)), Err(Error::Code(1)));
    let short = sealed("fe80::1", "ff02::1:ff00:1", 255, &plain[..20]);
    assert_eq!(read(&short), Err(Error::TooShort(20)));
    let grouped = sealed("fe80::1", "ff02::1:ff00:1", 255, &solicitation_of("ff02::1", &[]));
    assert_eq!(read(&grouped), Err(Error::MulticastTarget(at("ff02::1"))));
    let empty = solicitation_of("2001:db8::1", &[14, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(read(&sealed("fe80::1", "ff02::1:ff00:1", 255, &empty)), Err(Error::EmptyOption));
    let overrun = solicitation_of("2001:db8::1", &[14, 2, 0, 0, 0, 0, 0, 0]);
    assert_eq!(read(&sealed("fe80::1", "ff02::1:ff00:1", 255, &overrun)), Err(Error::TooShort(32)));
}

#[test]
fn a_link_layer_option_is_sixteen_octets_holding_a_station() {
    let ethernet = solicitation_of("2001:db8::1", &[1, 1, 2, 0, 0, 0, 0, 1]);
    assert_eq!(read(&sealed("fe80::1", "ff02::1:ff00:1", 255, &ethernet)), Err(Error::LinkLayer));
    let broadcast = [1, 2, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let packet =
        sealed("fe80::1", "ff02::1:ff00:1", 255, &solicitation_of("2001:db8::1", &broadcast));
    assert_eq!(read(&packet), Err(Error::LinkLayer));
}

#[test]
fn a_solicitation_from_nobody_goes_to_a_group_and_names_no_station() {
    let checking = solicitation_of("2001:db8::1", &[]);
    let dad = sealed("::", "ff02::1:ff00:1", 255, &checking);
    let expected = Solicitation { target: at("2001:db8::1"), link: None };
    assert_eq!(read(&dad), Ok(Some(Message::Solicitation(expected))));
    let unicast = sealed("::", "2001:db8::1", 255, &checking);
    assert_eq!(read(&unicast), Err(Error::FromNobody));
    let named = solicitation_of("2001:db8::1", &SOLICITATION[64..]);
    assert_eq!(read(&sealed("::", "ff02::1:ff00:1", 255, &named)), Err(Error::FromNobody));
}

#[test]
fn an_advertisement_to_a_group_is_not_solicited() {
    let target = at("2001:db8::1");
    let solicited = [&[136, 0, 0, 0, 0x40, 0, 0, 0][..], &target.octets()].concat();
    let packet = sealed("2001:db8::1", "ff02::1", 255, &solicited);
    assert_eq!(read(&packet), Err(Error::SolicitedToGroup));
    let told = [&[136, 0, 0, 0, 0x20, 0, 0, 0][..], &target.octets()].concat();
    let expected =
        Advertisement { target, router: false, solicited: false, overrides: true, link: None };
    let unsolicited = sealed("2001:db8::1", "ff02::1", 255, &told);
    assert_eq!(read(&unsolicited), Ok(Some(Message::Advertisement(expected))));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_message_parses_back((src, dst, message) in message()) {
        let bytes = write(src, dst, &message);
        prop_assert_eq!(read(&bytes), Ok(Some(message)));
    }

    #[test]
    fn any_bytes_are_a_message_or_are_refused(
        message in proptest::collection::vec(any::<u8>(), 0..120),
        hop_limit in prop_oneof![Just(255u8), any::<u8>()],
    ) {
        let packet = ipv6::write(at("fe80::1"), at("ff02::1:ff00:1"), hop_limit, 58, &message);
        if let Ok(Some(read)) = read(&packet) {
            let again = write(at("fe80::1"), at("ff02::1:ff00:1"), &read);
            prop_assert_eq!(parse(&ipv6::parse(&again).unwrap()), Ok(Some(read)));
        }
    }
}

const NS_ETHERNET: [u8; 80] = [
    0x60, 0x01, 0x23, 0x45, 0x00, 0x28, 0x3A, 0xFF, 0xFE, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xFF, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x01, 0xFF, 0x00, 0x00, 0x01, 0x87, 0x00, 0x8F, 0x7F, 0x00, 0x00, 0x00, 0x00,
    0x20, 0x01, 0x0D, 0xB8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x01, 0x01, 0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00, 0x0E, 0x01, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
];

const NS_STATION: [u8; 88] = [
    0x60, 0x01, 0x23, 0x45, 0x00, 0x30, 0x3A, 0xFF, 0xFE, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xFF, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x01, 0xFF, 0x00, 0x00, 0x01, 0x87, 0x00, 0x68, 0x9F, 0x00, 0x00, 0x00, 0x00,
    0x20, 0x01, 0x0D, 0xB8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x01, 0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x0E, 0x01, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
];

const N6DRC_MAC: [u8; 6] = [0x02, 0x5C, 0xAC, 0x70, 0xF8, 0x00];

fn to_station(link: LinkLayer) -> Option<LinkLayer> {
    match link {
        LinkLayer::Ethernet(N6DRC_MAC) => Some(LinkLayer::Station(station("N6DRC"))),
        LinkLayer::Ethernet(_) | LinkLayer::Station(_) => None,
    }
}

fn to_ethernet(link: LinkLayer) -> Option<LinkLayer> {
    match link {
        LinkLayer::Station(_) => Some(LinkLayer::Ethernet(N6DRC_MAC)),
        LinkLayer::Ethernet(_) => None,
    }
}

#[test]
fn link_layer_options_are_rewritten_keeping_the_others_and_the_flow_label() {
    assert_eq!(relink(&NS_ETHERNET, to_station), Ok(NS_STATION.to_vec()));
    assert_eq!(relink(&NS_STATION, to_ethernet), Ok(NS_ETHERNET.to_vec()));
}

#[test]
fn an_option_with_no_counterpart_is_dropped() {
    let options = [&[1, 1, 0x06, 0, 0, 0, 0, 9][..], &[14, 1, 1, 2, 3, 4, 5, 6]].concat();
    let unknown =
        sealed("fe80::1", "ff02::1:ff00:1", 255, &solicitation_of("2001:db8::1", &options));
    let without = solicitation_of("2001:db8::1", &[14, 1, 1, 2, 3, 4, 5, 6]);
    assert_eq!(
        relink(&unknown, to_station),
        Ok(sealed("fe80::1", "ff02::1:ff00:1", 255, &without))
    );
}

#[test]
fn routers_and_redirects_have_their_options_rewritten_too() {
    let advertisement =
        [&[134, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0][..], &[1, 1], &N6DRC_MAC].concat();
    let rewritten = [&advertisement[..16], &NS_STATION[64..80]].concat();
    let from = sealed("fe80::1", "ff02::1", 255, &advertisement);
    assert_eq!(relink(&from, to_station), Ok(sealed("fe80::1", "ff02::1", 255, &rewritten)));
}

#[test]
fn other_packets_pass_and_a_damaged_one_is_refused() {
    let echo = sealed("fe80::1", "fe80::2", 64, &[128, 0, 0, 0, 0, 1, 0, 1]);
    assert_eq!(relink(&echo, to_station), Ok(echo.clone()));
    let mut damaged = NS_ETHERNET;
    damaged[79] ^= 1;
    assert_eq!(relink(&damaged, to_station), Err(Error::Checksum));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_rewrite_and_its_reverse_give_the_packet_back(
        kind in prop_oneof![Just(133u8), Just(134u8), Just(135u8), Just(136u8)],
        nonce in any::<[u8; 6]>(),
        first in any::<bool>(),
    ) {
        let fixed: &[u8] = match kind {
            133 => &[133, 0, 0, 0, 0, 0, 0, 0],
            134 => &[134, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            _ => &NS_ETHERNET[40..64],
        };
        let mut fixed = fixed.to_vec();
        fixed[0] = kind;
        fixed[2..4].fill(0);
        let link = [&[1, 1][..], &N6DRC_MAC].concat();
        let other = [&[14, 1][..], &nonce].concat();
        let options = if first { [link, other].concat() } else { [other, link].concat() };
        let packet = sealed("fe80::1", "ff02::1", 255, &[&fixed[..], &options].concat());
        let there = relink(&packet, to_station).unwrap();
        prop_assert_eq!(relink(&there, to_ethernet), Ok(packet));
    }

    #[test]
    fn any_packet_is_relinked_or_refused(message in proptest::collection::vec(any::<u8>(), 0..80)) {
        let packet = ipv6::write(at("fe80::1"), at("ff02::1"), 255, 58, &message);
        let _ = relink(&packet, to_station);
    }
}
