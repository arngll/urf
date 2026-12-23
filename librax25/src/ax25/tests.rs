// SPDX-License-Identifier: ISC

use std::mem::offset_of;

use proptest::collection::vec;
use proptest::prelude::*;

use super::{Address, Difference, FullSockaddr, NotAPath, NotAnAddress, Path};

fn address(text: &str) -> Address {
    Address::parse(text.as_bytes()).unwrap()
}

fn path(text: &str) -> Path {
    Path::parse(text.as_bytes()).unwrap()
}

#[test]
fn an_address_is_six_shifted_characters_and_an_ssid() {
    let cases: [(&str, [u8; 7], &str); 6] = [
        ("KZ2Y", [0x96, 0xb4, 0x64, 0xb2, 0x40, 0x40, 0x00], "KZ2Y"),
        ("kz2y-7", [0x96, 0xb4, 0x64, 0xb2, 0x40, 0x40, 0x0e], "KZ2Y-7"),
        ("KZ2YAB-15", [0x96, 0xb4, 0x64, 0xb2, 0x82, 0x84, 0x1e], "KZ2YAB-15"),
        ("RELAY-1*", [0xa4, 0x8a, 0x98, 0x82, 0xb2, 0x40, 0x82], "RELAY-1"),
        ("KZ2Y-0 \t\r\n", [0x96, 0xb4, 0x64, 0xb2, 0x40, 0x40, 0x00], "KZ2Y"),
        ("", [0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x00], ""),
    ];
    for (text, octets, written) in cases {
        assert_eq!(address(text), Address(octets), "{text}");
        assert_eq!(address(text).to_string(), written, "{text}");
    }
}

#[test]
fn a_word_that_is_no_address_is_refused_with_the_reason() {
    let cases = [
        ("KZ2YABC", NotAnAddress::LongCallsign),
        ("-1", NotAnAddress::NoCallsign),
        ("KZ2Y-", NotAnAddress::Ssid),
        ("KZ2Y-16", NotAnAddress::Ssid),
        ("KZ2Y-4294967297", NotAnAddress::Ssid),
        ("KZ2Y-x", NotAnAddress::Ssid),
        ("KZ/2Y", NotAnAddress::Character(b'/')),
        ("KZ2Y**", NotAnAddress::Character(b'*')),
        ("KZ2Y X", NotAnAddress::Character(b'X')),
        (" KZ2Y", NotAnAddress::Character(b'K')),
    ];
    for (text, why) in cases {
        assert_eq!(Address::parse(text.as_bytes()), Err(why), "{text:?}");
    }
}

#[test]
fn a_zero_octet_ends_an_addresss_text() {
    assert_eq!(Address([0; 7]).to_string(), "");
    let ended = Address([0x96, 0xb4, 0x00, 0xb2, 0x40, 0x40, 0x02]);
    assert_eq!(ended.to_string(), "KZ");
}

#[test]
fn only_capitals_digits_and_spaces_are_valid_in_a_callsign() {
    assert!(address("KZ2Y-1").is_valid());
    assert!(Address::NULL.is_valid());
    assert!(!Address([0; 7]).is_valid());
    assert!(!Address([0x96, 0xb4, 0x5a, 0xb2, 0x40, 0x40, 0x00]).is_valid());
}

#[test]
fn an_address_without_a_callsign_or_an_ssid_is_null_whether_blank_or_zeroed() {
    assert!(Address::NULL.is_null());
    assert!(Address([0; 7]).is_null());
    assert!(Address([0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0xe1]).is_null());
    assert!(!Address([0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x02]).is_null());
    assert!(!address("KZ2Y").is_null());
    assert!(address("KZ2Y").has_callsign());
    assert!(!address("*").has_callsign());
}

#[test]
fn two_addresses_are_compared_by_callsign_and_then_by_ssid_alone() {
    let kz2y = address("KZ2Y");
    let repeated_with_reserved_bits = Address([0x96, 0xb4, 0x64, 0xb2, 0x40, 0x40, 0xe1]);
    assert_eq!(kz2y.difference(kz2y), Difference::None);
    assert_eq!(kz2y.difference(repeated_with_reserved_bits), Difference::None);
    assert_eq!(kz2y.difference(address("KZ2Y-1")), Difference::Ssid);
    assert_eq!(kz2y.difference(address("KZ2X-1")), Difference::Callsign);
}

#[test]
fn a_path_is_a_destination_and_the_digipeaters_after_an_optional_via() {
    let relayed = path("KZ2Y RELAY WIDE2-1");
    assert_eq!(relayed.destination(), address("KZ2Y"));
    assert_eq!(relayed.digipeaters(), [address("RELAY"), address("WIDE2-1")]);
    for text in ["KZ2Y via RELAY WIDE2-1", "KZ2Y\tV\tRELAY WIDE2-1\r\n", "KZ2Y V VIA RELAY WIDE2-1"]
    {
        assert_eq!(path(text), relayed, "{text:?}");
    }
    assert_eq!(path("KZ2Y VIA").digipeaters(), []);
    assert_eq!(path("KZ2Y RELAY VIA").digipeaters(), [address("RELAY"), address("VIA")]);
}

#[test]
fn a_path_takes_eight_digipeaters_and_does_not_read_a_ninth() {
    let eight = ["A", "B", "C", "D", "E", "F", "G", "H"].map(address);
    assert_eq!(path("KZ2Y VIA A B C D E F G H TOOLONG").digipeaters(), eight);
}

#[test]
fn text_without_a_word_is_the_null_address_and_a_list_without_one_is_refused() {
    assert_eq!(path("").destination(), Address::NULL);
    assert_eq!(path(" \n").destination(), Address::NULL);
    assert_eq!(Path::from_words([]), Err(NotAPath::NoDestination));
}

#[test]
fn a_path_names_the_word_that_is_no_address() {
    let refused = NotAPath::Word { word: b"RELAY-16".to_vec(), why: NotAnAddress::Ssid };
    assert_eq!(Path::parse(b"KZ2Y VIA RELAY-16"), Err(refused));
}

#[test]
fn full_sockaddr_ax25_is_72_octets() {
    assert_eq!(size_of::<Address>(), 7);
    assert_eq!(align_of::<Address>(), 1);
    assert_eq!(size_of::<FullSockaddr>(), 72);
    assert_eq!(offset_of!(FullSockaddr, family), 0);
    assert_eq!(offset_of!(FullSockaddr, call), 2);
    assert_eq!(offset_of!(FullSockaddr, ndigis), 12);
    assert_eq!(offset_of!(FullSockaddr, digipeaters), 16);
}

fn written_address() -> impl Strategy<Value = (String, String)> {
    ("[A-Z0-9]{1,6}", 0..=15u8).prop_map(|(call, ssid)| {
        let canonical = if ssid == 0 { call.clone() } else { format!("{call}-{ssid}") };
        (format!("{}-{ssid}", call.to_lowercase()), canonical)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn an_address_reads_back_as_written((text, canonical) in written_address()) {
        let read = address(&text);
        prop_assert_eq!(read.to_string(), canonical.clone());
        prop_assert_eq!(address(&canonical), read);
        prop_assert!(read.is_valid());
    }

    #[test]
    fn any_octets_are_refused_or_are_an_address_that_reads_back(
        text in prop_oneof![vec(any::<u8>(), 0..16), "[A-Za-z0-9* -]{0,10}".prop_map(String::into_bytes)]
    ) {
        if let Ok(read) = Address::parse(&text) {
            let again = address(&read.to_string());
            prop_assert_eq!(again.difference(read), Difference::None);
        }
    }

    #[test]
    fn any_seven_octets_have_a_text(octets in any::<[u8; 7]>()) {
        prop_assert!(Address(octets).to_string().len() <= Address::LONGEST_TEXT);
    }

    #[test]
    fn a_path_reads_back_as_written(
        destination in written_address(),
        digipeaters in vec(written_address(), 0..=8),
    ) {
        let mut text = destination.0;
        for (digipeater, _) in &digipeaters {
            text.push(' ');
            text.push_str(digipeater);
        }
        let read = path(&text);
        prop_assert_eq!(read.destination().to_string(), destination.1);
        let written: Vec<String> = read.digipeaters().iter().map(Address::to_string).collect();
        let expected: Vec<String> =
            digipeaters.into_iter().map(|(_, canonical)| canonical).collect();
        prop_assert_eq!(written, expected);
    }

    #[test]
    fn any_octets_are_refused_or_are_a_path_of_at_most_eight_digipeaters(
        text in prop_oneof![vec(any::<u8>(), 0..64), "[AV 1*-]{0,64}".prop_map(String::into_bytes)]
    ) {
        if let Ok(read) = Path::parse(&text) {
            prop_assert!(read.digipeaters().len() <= 8);
        }
    }
}
