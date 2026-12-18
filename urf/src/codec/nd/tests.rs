// SPDX-License-Identifier: ISC

use std::net::Ipv6Addr;

use proptest::prelude::*;

use super::*;
use crate::codec::ipv6;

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

fn sealed(src: &str, dst: &str, hop_limit: u8, message: &[u8]) -> Vec<u8> {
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

fn solicitation_of(target: &str, options: &[u8]) -> Vec<u8> {
    [&[135, 0, 0, 0, 0, 0, 0, 0][..], &at(target).octets(), options].concat()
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
    let options =
        [14, 1, 1, 2, 3, 4, 5, 6, 1, 2, 0x5C, 0xAC, 0x70, 0xF8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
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
    let solicited = [&[136, 0, 0, 0, 0x40, 0, 0, 0][..], &at("2001:db8::1").octets()].concat();
    let packet = sealed("2001:db8::1", "ff02::1", 255, &solicited);
    assert_eq!(read(&packet), Err(Error::SolicitedToGroup));
    let told = [&[136, 0, 0, 0, 0x20, 0, 0, 0][..], &at("2001:db8::1").octets()].concat();
    let expected = Advertisement {
        target: at("2001:db8::1"),
        router: false,
        solicited: false,
        overrides: true,
        link: None,
    };
    assert_eq!(
        read(&sealed("2001:db8::1", "ff02::1", 255, &told)),
        Ok(Some(Message::Advertisement(expected)))
    );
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
