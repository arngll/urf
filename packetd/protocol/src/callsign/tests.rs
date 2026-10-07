// SPDX-License-Identifier: ISC

use super::*;

// --- parse, don't validate: exact byte layouts from AX.25 spec ---

#[test]
fn n7lem_encodes_correctly() {
    let cs = Callsign::try_from("N7LEM").unwrap();
    assert_eq!(cs.0, [b'N', b'7', b'L', b'E', b'M', 0]);
}

#[test]
fn nj7p_encodes_correctly() {
    let cs = Callsign::try_from("NJ7P").unwrap();
    assert_eq!(cs.0, [b'N', b'J', b'7', b'P', 0, 0]);
}

#[test]
fn n7oo_encodes_correctly() {
    let cs = Callsign::try_from("N7OO").unwrap();
    assert_eq!(cs.0, [b'N', b'7', b'O', b'O', 0, 0]);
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
    assert_eq!(Callsign::try_from("n7lem"), Ok(Callsign(*b"N7LEM\0")));
    assert_eq!(Callsign::try_from("Nj7P"), Ok(Callsign(*b"NJ7P\0\0")));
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
fn a_callsign_says_what_is_wrong_with_it() {
    assert_eq!(Callsign::try_from(""), Err(Error::Empty));
    assert_eq!(Callsign::try_from("TOOLONG1"), Err(Error::TooLong));
    assert_eq!(Callsign::try_from("N7LEM!"), Err(Error::InvalidChar('!')));
    assert_eq!(Callsign::try_from("NJ7P-1"), Err(Error::InvalidChar('-')));
    assert_eq!(Callsign::try_from("N7LEM0"), Ok(Callsign(*b"N7LEM0")));
}

#[test]
fn the_callsign_parser_stops_where_the_callsign_does() {
    let mut input = "NJ7P-1";
    assert_eq!(
        callsign(&mut input),
        Ok(Callsign::try_from("NJ7P").unwrap())
    );
    assert_eq!(input, "-1");
}

mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::tests::strategy;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

        #[test]
        fn a_callsign_reads_back_as_it_displays(call in strategy::callsign()) {
            prop_assert_eq!(Callsign::try_from(call.to_string().as_str()), Ok(call));
        }

        #[test]
        fn any_text_parses_or_is_refused(text in ".{0,12}") {
            let _ = Callsign::try_from(text.as_str());
        }
    }
}
