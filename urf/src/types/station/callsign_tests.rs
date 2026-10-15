// SPDX-License-Identifier: ISC

use super::*;

// --- parse, don't validate: exact byte layouts from AX.25 spec ---

#[test]
fn n7lem_encodes_correctly() {
    let cs = Callsign::try_from("N7LEM").unwrap();
    assert_eq!(cs.as_bytes(), b"N7LEM");
}

#[test]
fn nj7p_encodes_correctly() {
    let cs = Callsign::try_from("NJ7P").unwrap();
    assert_eq!(cs.as_bytes(), b"NJ7P");
}

#[test]
fn n7oo_encodes_correctly() {
    let cs = Callsign::try_from("N7OO").unwrap();
    assert_eq!(cs.as_bytes(), b"N7OO");
}

// --- error cases ---

#[test]
fn empty_string_is_error() {
    assert!(Callsign::try_from("").is_err());
}

#[test]
fn too_long_is_error() {
    assert!(Callsign::try_from("TOOLONG1").is_err());
}

#[test]
fn lowercase_folds_to_uppercase() {
    assert_eq!(Callsign::try_from("n7lem").map(|call| call.to_string()), Ok("N7LEM".to_owned()));
    assert_eq!(Callsign::try_from("Nj7P").map(|call| call.to_string()), Ok("NJ7P".to_owned()));
}

// --- Display ---

#[test]
fn display_strips_trailing_padding() {
    let cs = Callsign::try_from("NJ7P").unwrap();
    assert_eq!(cs.to_string(), "NJ7P");
}

// --- len and as_bytes ---

#[test]
fn len_short_callsign() {
    assert_eq!(Callsign::try_from("NJ7P").unwrap().len(), 4);
}

#[test]
fn len_full_callsign() {
    assert_eq!(Callsign::try_from("N7LEM0").unwrap().len(), 6);
}

#[test]
fn as_bytes_returns_significant_only() {
    assert_eq!(Callsign::try_from("NJ7P").unwrap().as_bytes(), b"NJ7P");
}

#[test]
fn as_bytes_full_callsign() {
    assert_eq!(Callsign::try_from("N7LEM0").unwrap().as_bytes(), b"N7LEM0");
}

// --- Equality ---

#[test]
fn same_callsign_is_equal() {
    let a = Callsign::try_from("NJ7P").unwrap();
    let b = Callsign::try_from("NJ7P").unwrap();
    assert_eq!(a, b);
}

#[test]
fn a_character_past_ascii_is_refused_as_itself_or_as_too_long() {
    assert_eq!(Callsign::try_from("ÅB"), Err(Error::InvalidChar('Å')));
    assert_eq!(Callsign::try_from("N7LÅ"), Err(Error::InvalidChar('Å')));
    assert_eq!(Callsign::try_from("N-Å"), Err(Error::InvalidChar('-')));
    assert_eq!(Callsign::try_from("N7LEMÅ"), Err(Error::TooLong("N7LEMÅ".to_owned())));
}

fn specified(text: &str) -> Result<String, Error> {
    match text.len() {
        0 => Err(Error::Empty),
        1..=6 => match text.chars().find(|ch| !ch.is_ascii_alphanumeric()) {
            Some(bad) => Err(Error::InvalidChar(bad)),
            None => Ok(text.to_ascii_uppercase()),
        },
        _ => Err(Error::TooLong(text.to_owned())),
    }
}

fn parsed(text: &str) -> Result<String, Error> {
    Callsign::new(text).map(|call| call.as_str().to_owned())
}

#[test]
fn ascii_of_up_to_three_bytes_is_a_callsign_exactly_when_it_is_letters_and_digits() {
    for len in 0..=3 {
        for index in 0..1u32 << (7 * len) {
            let text: String =
                (0..len).map(|place| char::from((index >> (7 * place)) as u8 & 0x7f)).collect();
            assert_eq!(parsed(&text), specified(&text), "{text:?}");
        }
    }
}

#[test]
fn a_callsign_says_what_is_wrong_with_it() {
    assert_eq!(Callsign::try_from(""), Err(Error::Empty));
    assert_eq!(Callsign::try_from("TOOLONG1"), Err(Error::TooLong("TOOLONG1".to_owned())));
    assert_eq!(Callsign::try_from("N7LEM!"), Err(Error::InvalidChar('!')));
    assert_eq!(Callsign::try_from("NJ7P-1"), Err(Error::InvalidChar('-')));
    assert_eq!(Callsign::try_from("N7LEM0").map(|call| call.len()), Ok(6));
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    fn ascii_then_another_character() -> impl Strategy<Value = String> {
        ("[\\x00-\\x7f]{0,6}", any::<char>().prop_filter("past ASCII", |ch| !ch.is_ascii()))
            .prop_map(|(ascii, other)| format!("{ascii}{other}"))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_callsign_reads_back_as_it_displays(text in "[A-Z0-9]{1,6}") {
            let call = Callsign::try_from(text.as_str()).unwrap();
            prop_assert_eq!(Callsign::try_from(call.to_string().as_str()), Ok(call));
        }

        #[test]
        fn ascii_of_four_to_ten_bytes_is_a_callsign_exactly_when_it_is_letters_and_digits(
            text in prop_oneof!["[A-Za-z0-9]{4,10}", "[\\x00-\\x7f]{4,10}"],
        ) {
            prop_assert_eq!(parsed(&text), specified(&text));
        }

        #[test]
        fn a_character_past_ascii_is_never_in_a_callsign(text in ascii_then_another_character()) {
            prop_assert_eq!(parsed(&text), specified(&text));
            prop_assert!(parsed(&text).is_err());
        }

        #[test]
        fn any_text_parses_or_is_refused(text in ".{0,12}") {
            let _ = Callsign::try_from(text.as_str());
        }

        #[cfg(feature = "packet-api")]
        #[test]
        fn a_station_crosses_to_the_old_interface_and_comes_back(callsign in "[A-Z0-9]{1,6}", ssid in 0u32..16) {
            let wire = packet_api::Station { callsign, ssid };
            let id = Id::try_from(&wire).unwrap();
            prop_assert_eq!(packet_api::Station::from(id), wire);
        }

        #[cfg(feature = "packet-api")]
        #[test]
        fn any_old_interface_station_is_an_id_or_is_refused(callsign in any::<String>(), ssid in any::<u32>()) {
            let wire = packet_api::Station { callsign, ssid };
            if let Ok(id) = Id::try_from(&wire) {
                prop_assert_eq!(Id::try_from(&packet_api::Station::from(id)), Ok(id));
            }
        }
    }
}

#[test]
fn ascii_bytes_make_the_uppercase_callsign() {
    assert_eq!(Callsign::from_ascii(b"n0call"), Callsign::new("N0CALL"));
    assert_eq!(Callsign::from_ascii(b"N0CALL").unwrap().as_bytes(), b"N0CALL");
}

#[test]
fn ascii_bytes_that_are_no_callsign_are_refused() {
    assert_eq!(Callsign::from_ascii(b""), Err(Error::Empty));
    assert_eq!(Callsign::from_ascii(b"N0CALLS"), Err(Error::TooLong("N0CALLS".into())));
    assert_eq!(Callsign::from_ascii(b"N0-AL"), Err(Error::InvalidChar('-')));
    assert_eq!(Callsign::from_ascii(b"N0 AL"), Err(Error::InvalidChar(' ')));
}
