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
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("callsign must not be empty"),
            Self::TooLong => f.write_str("callsign must not exceed 6 characters"),
            Self::InvalidChar(c) => write!(f, "invalid callsign character: {c:?}"),
        }
    }
}

impl std::error::Error for ParseError {}

/// An AX.25 callsign: 1–6 uppercase ASCII alphanumeric chars,
/// stored as 6 bytes right-padded with spaces (`b' '`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Callsign(pub(crate) [u8; 6]);

impl TryFrom<&str> for Callsign {
    type Error = ParseError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        if s.is_empty() {
            return Err(ParseError::Empty);
        }
        if s.len() > 6 {
            return Err(ParseError::TooLong);
        }
        let mut bytes = [b' '; 6];
        for (i, c) in s.chars().enumerate() {
            if !matches!(c, 'A'..='Z' | '0'..='9') {
                return Err(ParseError::InvalidChar(c));
            }
            bytes[i] = c as u8;
        }
        Ok(Callsign(bytes))
    }
}

impl fmt::Display for Callsign {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Strip trailing space padding before displaying.
        let end = self
            .0
            .iter()
            .rposition(|&b| b != b' ')
            .map(|i| i + 1)
            .unwrap_or(0);
        // All stored bytes are ASCII (validated in TryFrom), so this is always valid UTF-8.
        let s = std::str::from_utf8(&self.0[..end]).expect("callsign bytes are always valid ASCII");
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
        assert_eq!(cs.0, [b'N', b'7', b'L', b'E', b'M', b' ']);
    }

    #[test]
    fn nj7p_encodes_correctly() {
        let cs = Callsign::try_from("NJ7P").unwrap();
        assert_eq!(cs.0, [b'N', b'J', b'7', b'P', b' ', b' ']);
    }

    #[test]
    fn n7oo_encodes_correctly() {
        let cs = Callsign::try_from("N7OO").unwrap();
        assert_eq!(cs.0, [b'N', b'7', b'O', b'O', b' ', b' ']);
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
    fn display_strips_trailing_spaces() {
        let cs = Callsign::try_from("NJ7P").unwrap();
        assert_eq!(cs.to_string(), "NJ7P");
    }

    // --- Equality ---

    #[test]
    fn same_callsign_is_equal() {
        let a = Callsign::try_from("NJ7P").unwrap();
        let b = Callsign::try_from("NJ7P").unwrap();
        assert_eq!(a, b);
    }
}
