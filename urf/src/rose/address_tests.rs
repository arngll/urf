// SPDX-License-Identifier: ISC

use super::*;

type RoseAddress = Address;

impl RoseAddress {
    /// The null address (all zeros).
    pub const NULL: Self = Self([0; 5]);
}

#[test]
fn parse_10_digits() {
    let addr = "2080931214".parse::<RoseAddress>().unwrap();
    assert_eq!(addr.0, [0x20, 0x80, 0x93, 0x12, 0x14]);
}

#[test]
fn parse_with_hyphen() {
    let addr = "2080-931214".parse::<RoseAddress>().unwrap();
    assert_eq!(addr.0, [0x20, 0x80, 0x93, 0x12, 0x14]);
}

#[test]
fn display() {
    let addr = Address([0x20, 0x80, 0x93, 0x12, 0x14]);
    assert_eq!(addr.hyphenated(), "2080-931214");
    assert_eq!(addr.to_string(), "2080931214");
}

#[test]
fn roundtrip() {
    let original = "2080-931214";
    let addr = original.parse::<RoseAddress>().unwrap();
    assert_eq!(addr.hyphenated(), original);
}

#[test]
fn dnic() {
    let addr = "2080-931214".parse::<RoseAddress>().unwrap();
    assert_eq!(addr.dnic(), 2080);
}

#[test]
fn null_address() {
    assert_eq!(RoseAddress::NULL.hyphenated(), "0000-000000");
    assert_eq!(RoseAddress::NULL.dnic(), 0);
}

#[test]
fn bad_length() {
    assert_eq!("123".parse::<RoseAddress>(), Err(ParseError::BadLength(3)));
}

#[test]
fn bad_digit() {
    assert_eq!("208093121X".parse::<RoseAddress>(), Err(ParseError::BadDigit('X')));
}

#[test]
fn all_nines() {
    let addr = "9999-999999".parse::<RoseAddress>().unwrap();
    assert_eq!(addr.0, [0x99, 0x99, 0x99, 0x99, 0x99]);
    assert_eq!(addr.dnic(), 9999);
}

#[test]
fn equality() {
    let a = "2080-931214".parse::<RoseAddress>().unwrap();
    let b = RoseAddress::from_bytes([0x20, 0x80, 0x93, 0x12, 0x14]).unwrap();
    assert_eq!(a, b);
}

#[test]
fn a_nibble_above_nine_is_not_a_digit() {
    assert_eq!(
        RoseAddress::from_bytes([0x20, 0x8A, 0x93, 0x12, 0x14]),
        Err(ParseError::BadNibble(0xA))
    );
    assert_eq!(
        RoseAddress::from_bytes([0xF0, 0x80, 0x93, 0x12, 0x14]),
        Err(ParseError::BadNibble(0xF))
    );
}
#[test]
fn the_ten_digits_pack_into_five_bytes_and_back() {
    let digits = [2, 0, 8, 0, 9, 3, 1, 2, 1, 4];
    let addr = RoseAddress::from_nibbles(digits.map(Digit));
    assert_eq!(addr.0, [0x20, 0x80, 0x93, 0x12, 0x14]);
    assert_eq!(addr.nibbles(), digits);
    assert_eq!(addr.dnic(), 2080);
    assert_eq!(RoseAddress::from_bytes([0x20, 0x8A, 0, 0, 0]), Err(ParseError::BadNibble(0xA)));
}

#[test]
fn an_ascii_digit_is_a_digit_and_nothing_else_is() {
    assert_eq!(Digit::of_ascii(b'0'), Some(Digit(0)));
    assert_eq!(Digit::of_ascii(b'7'), Some(Digit(7)));
    assert_eq!(Digit::of_ascii(b'x'), None);
}

#[test]
fn an_address_is_five_bcd_bytes_and_serializes_as_its_digits() {
    let addr = "2080931214".parse::<Address>().unwrap();
    assert_eq!(addr.as_bytes(), &[0x20, 0x80, 0x93, 0x12, 0x14]);
    assert_eq!(serde_json::to_string(&addr).unwrap(), "\"2080931214\"");
}

#[test]
fn hyphens_between_the_digits_are_skipped_in_a_stored_address_too() {
    for text in ["2080-931214", "208-0931-214", "2080931214"] {
        let stored = serde_json::to_string(text).unwrap();
        let read = serde_json::from_str::<Address>(&stored).unwrap();
        assert_eq!(read, Address([0x20, 0x80, 0x93, 0x12, 0x14]), "{text}");
    }
}

/// A digit is zero to nine, and a nibble above nine is none.
#[test]
fn a_digit_is_zero_to_nine() {
    assert_eq!(Digit::try_from(0), Ok(Digit(0)));
    assert_eq!(Digit::try_from(9), Ok(Digit(9)));
    assert_eq!(Digit::try_from(0xA), Err(ParseError::BadNibble(0xA)));
}

/// Debug shows the type name around the address in its display form.
#[test]
fn debug_names_the_type_round_the_displayed_address() {
    assert_eq!(
        format!("{:?}", Address([0x20, 0x80, 0x93, 0x12, 0x14])),
        "RoseAddress(2080-931214)"
    );
}

#[test]
fn a_prefix_is_as_many_of_an_addresss_digits_as_it_counts() {
    let address = "2080931214".parse::<RoseAddress>().unwrap();
    let four = address.prefix(4);
    assert_eq!((four.to_string(), four.digits()), ("2080".into(), 4));
    assert_eq!(four.address(), "2080000000".parse::<RoseAddress>().unwrap());
    assert_eq!(address.prefix(0).to_string(), "");
    assert_eq!(address.prefix(10).to_string(), "2080931214");
    assert_eq!(address.prefix(11), address.prefix(10));
}

#[test]
fn prefixes_that_differ_only_in_digits_they_do_not_count_are_one() {
    let address = |digits: &str| digits.parse::<RoseAddress>().unwrap();
    assert_eq!(address("2080000000").prefix(4), address("2080999999").prefix(4));
    assert_ne!(address("2080000000").prefix(4), address("2080000000").prefix(5));
    assert_ne!(address("2080000000").prefix(4), address("2081000000").prefix(4));
}
