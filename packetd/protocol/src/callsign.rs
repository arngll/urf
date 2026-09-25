//! Callsign — the fundamental atom of amateur radio identity.
//!
//! A callsign is 1–6 uppercase ASCII alphanumeric characters,
//! stored right-padded with zero bytes to exactly 6 bytes.
//! The zero-padding is internal storage; wire encoding (shifted ASCII,
//! space-padded) is handled by `station::WireId`.

use std::fmt;

use winnow::error::ParserError;
use winnow::prelude::*;
use winnow::token::take_while;

/// Error returned when a string cannot be parsed as a callsign.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Input was empty.
    #[error("callsign must not be empty")]
    Empty,
    /// Input exceeded 6 characters.
    #[error("callsign must not exceed 6 characters")]
    TooLong,
    /// Input contained a character outside `[A-Z0-9]`.
    #[error("invalid callsign character: {0:?}")]
    InvalidChar(char),
}

/// A callsign: 1–6 uppercase ASCII alphanumeric chars,
/// stored as 6 bytes right-padded with zero bytes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Callsign(pub(crate) [u8; 6]);

impl Callsign {
    /// The number of significant characters (excluding zero-padding).
    /// Always >= 1 (empty callsigns are rejected by TryFrom).
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.0.iter().position(|&b| b == 0).unwrap_or(6)
    }

    /// The significant bytes (excluding zero-padding).
    pub fn as_bytes(&self) -> &[u8] {
        &self.0[..self.len()]
    }
}

impl<'a> ParserError<&'a str> for Error {
    type Inner = Self;

    /// Reached where a callsign character is wanted and there is none:
    /// nothing at all, or a character that is not one.
    fn from_input(input: &&'a str) -> Self {
        input
            .chars()
            .next()
            .map_or(Error::Empty, Error::InvalidChar)
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

/// A callsign character: an uppercase letter or a digit.
fn is_call_char(c: char) -> bool {
    matches!(c, 'A'..='Z' | '0'..='9')
}

/// The callsign at the front of `input`: one to six characters,
/// stopping before anything that is not one.  A seventh is too long.
pub(crate) fn callsign(input: &mut &str) -> Result<Callsign, Error> {
    let text = take_while(1..=6, is_call_char).parse_next(input)?;
    if input.starts_with(is_call_char) {
        return Err(Error::TooLong);
    }
    let mut bytes = [0u8; 6];
    for (slot, byte) in bytes.iter_mut().zip(text.bytes()) {
        *slot = byte;
    }
    Ok(Callsign(bytes))
}

impl TryFrom<&str> for Callsign {
    type Error = Error;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        let mut input = s;
        let call = callsign(&mut input)?;
        match input.chars().next() {
            None => Ok(call),
            Some(c) => Err(Error::InvalidChar(c)),
        }
    }
}

impl fmt::Display for Callsign {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = std::str::from_utf8(self.as_bytes()).expect("callsign bytes are validated ASCII");
        f.write_str(s)
    }
}

#[cfg(test)]
mod tests {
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
    fn lowercase_is_error() {
        assert!(Callsign::try_from("lower").is_err());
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
        assert_eq!(Callsign::try_from("lower"), Err(Error::InvalidChar('l')));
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
        use crate::strategy;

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
}
