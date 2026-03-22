//! Callsign — the fundamental atom of amateur radio identity.
//!
//! An AX.25 callsign is 1–6 uppercase ASCII alphanumeric characters,
//! stored right-padded with spaces to exactly 6 bytes.
//!
//! Reference: AX.25 v2.2 spec §3.12, figures 3.5/3.6.

use std::fmt;

/// Error returned when a string cannot be parsed as a callsign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// Input was empty.
    Empty,
    /// Input exceeded 6 characters.
    TooLong,
    /// Input contained a character outside `[A-Z0-9]`.
    InvalidChar(char),
}

impl fmt::Display for ParseError {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        todo!()
    }
}

impl std::error::Error for ParseError {}

/// An AX.25 callsign: 1–6 uppercase ASCII alphanumeric chars,
/// stored as 6 bytes right-padded with spaces (`b' '`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Callsign(pub(crate) [u8; 6]);

impl TryFrom<&str> for Callsign {
    type Error = ParseError;

    fn try_from(_s: &str) -> Result<Self, Self::Error> {
        todo!()
    }
}

impl fmt::Display for Callsign {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        todo!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- parse, don't validate: exact byte layouts from AX.25 spec ---

    #[test]
    #[ignore]
    fn n7lem_encodes_correctly() {
        let cs = Callsign::try_from("N7LEM").unwrap();
        assert_eq!(cs.0, [b'N', b'7', b'L', b'E', b'M', b' ']);
    }

    #[test]
    #[ignore]
    fn nj7p_encodes_correctly() {
        let cs = Callsign::try_from("NJ7P").unwrap();
        assert_eq!(cs.0, [b'N', b'J', b'7', b'P', b' ', b' ']);
    }

    #[test]
    #[ignore]
    fn n7oo_encodes_correctly() {
        let cs = Callsign::try_from("N7OO").unwrap();
        assert_eq!(cs.0, [b'N', b'7', b'O', b'O', b' ', b' ']);
    }

    // --- error cases ---

    #[test]
    #[ignore]
    fn empty_string_is_error() {
        assert!(Callsign::try_from("").is_err());
    }

    #[test]
    #[ignore]
    fn too_long_is_error() {
        assert!(Callsign::try_from("TOOLONG1").is_err());
    }

    #[test]
    #[ignore]
    fn lowercase_is_error() {
        assert!(Callsign::try_from("lower").is_err());
    }

    // --- Display ---

    #[test]
    #[ignore]
    fn display_strips_trailing_spaces() {
        let cs = Callsign::try_from("NJ7P").unwrap();
        assert_eq!(cs.to_string(), "NJ7P");
    }

    // --- Equality ---

    #[test]
    #[ignore]
    fn same_callsign_is_equal() {
        let a = Callsign::try_from("NJ7P").unwrap();
        let b = Callsign::try_from("NJ7P").unwrap();
        assert_eq!(a, b);
    }
}
