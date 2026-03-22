//! Callsign — the fundamental atom of amateur radio identity.
//!
//! A callsign is 1–6 uppercase ASCII alphanumeric characters,
//! stored right-padded with zero bytes to exactly 6 bytes.
//! The zero-padding is internal storage; wire encoding (shifted ASCII,
//! space-padded) is handled by `station::WireId`.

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

/// A callsign: 1–6 uppercase ASCII alphanumeric chars,
/// stored as 6 bytes right-padded with zero bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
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

impl TryFrom<&str> for Callsign {
    type Error = ParseError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        if s.is_empty() {
            return Err(ParseError::Empty);
        }
        if s.len() > 6 {
            return Err(ParseError::TooLong);
        }
        let mut bytes = [0u8; 6];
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
        // Strip trailing zero padding before displaying.
        let end = self
            .0
            .iter()
            .rposition(|&b| b != 0)
            .map(|i| i + 1)
            .unwrap_or(0);
        // All stored bytes are ASCII (validated in TryFrom).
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
}
