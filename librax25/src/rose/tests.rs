// SPDX-License-Identifier: ISC

use proptest::collection::vec;
use proptest::prelude::*;

use super::{Address, NotAnAddress};

#[test]
fn an_address_is_ten_digits_two_to_an_octet() {
    let address = Address::parse(b"3100123456").unwrap();
    assert_eq!(address, Address([0x31, 0x00, 0x12, 0x34, 0x56]));
    assert_eq!(address.to_string(), "3100123456");
}

#[test]
fn hyphens_between_the_digits_are_skipped() {
    for text in ["3100-123456", "310-0123-456"] {
        let address = Address::parse(text.as_bytes()).unwrap();
        assert_eq!(address.to_string(), "3100123456", "{text}");
    }
}

#[test]
fn octets_that_are_no_digits_are_written_in_hexadecimal_capitals() {
    assert_eq!(Address([0x31, 0x00, 0xab, 0xcd, 0xef]).to_string(), "3100ABCDEF");
}

#[test]
fn anything_but_ten_digits_is_refused() {
    for text in
        ["", "310012345", "31001234567", "310012345x", "3100ABCDEF", "3100,12345", "3100-12345"]
    {
        assert_eq!(Address::parse(text.as_bytes()), Err(NotAnAddress), "{text}");
    }
}

#[test]
fn a_rose_address_is_five_octets() {
    assert_eq!(size_of::<Address>(), 5);
    assert_eq!(align_of::<Address>(), 1);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn an_address_reads_back_as_written(text in "[0-9]{10}") {
        prop_assert_eq!(Address::parse(text.as_bytes()).unwrap().to_string(), text);
    }

    #[test]
    fn any_five_octets_have_a_text_of_ten_characters(octets in any::<[u8; 5]>()) {
        prop_assert_eq!(Address(octets).to_string().len(), Address::LONGEST_TEXT);
    }

    #[test]
    fn any_octets_are_refused_or_are_an_address_written_as_them(
        text in prop_oneof![vec(any::<u8>(), 0..16), "[0-9a-f-]{9,12}".prop_map(String::into_bytes)]
    ) {
        if let Ok(address) = Address::parse(&text) {
            let digits: Vec<u8> = text.into_iter().filter(|&octet| octet != b'-').collect();
            prop_assert_eq!(address.to_string().into_bytes(), digits);
        }
    }
}
