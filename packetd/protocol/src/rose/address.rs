//! ROSE address: 10-digit BCD (5 bytes).
//!
//! Format: DNIC (4 digits) + node address (6 digits).
//! Each byte holds two BCD digits (high nibble first).
//! Display as "DDDD-NNNNNN" (e.g., "2080-931214").

use std::fmt;

use winnow::combinator::{preceded, repeat};
use winnow::error::ParserError;
use winnow::prelude::*;
use winnow::token::{one_of, take_while};

/// A ROSE network address: 10-digit BCD in 5 bytes.
///
/// First 4 digits are the DNIC (Data Network Identification Code),
/// remaining 6 digits are the node address within that network.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RoseAddress([u8; 5]);

/// Error parsing a ROSE address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// Input is not exactly 10 decimal digits.
    #[error("ROSE address must be 10 digits, got {0}")]
    BadLength(usize),
    /// Non-digit character encountered.
    #[error("ROSE address contains non-digit: '{0}'")]
    BadDigit(char),
    /// A BCD nibble off the wire above nine.
    #[error("ROSE address BCD nibble {0:#X} is not a digit")]
    BadNibble(u8),
}

impl RoseAddress {
    /// The null address (all zeros).
    #[cfg(test)]
    pub const NULL: Self = Self([0; 5]);

    /// Parse from a 10-character decimal string (with optional hyphen
    /// after the 4th digit for readability).
    pub fn parse_str(s: &str) -> Result<Self, ParseError> {
        Self::parser(&mut { s })
    }

    /// Ten digits, hyphens between them dropped, to the end of the
    /// text.
    fn parser(input: &mut &str) -> Result<Self, ParseError> {
        let digit = preceded(take_while(0.., '-'), one_of('0'..='9'));
        let digits: Vec<u8> = repeat(0.., digit.map(|c: char| c as u8 - b'0')).parse_next(input)?;
        take_while::<_, _, ParseError>(0.., '-').parse_next(input)?;
        if let Some(c) = input.chars().next() {
            return Err(ParseError::BadDigit(c));
        }
        let digits: [u8; 10] = digits
            .as_slice()
            .try_into()
            .map_err(|_| ParseError::BadLength(digits.len()))?;
        Ok(Self::from_nibbles(digits))
    }

    /// Five bytes from ten digits, two to a byte, the first in the
    /// high nibble.
    pub(crate) fn from_nibbles(digits: [u8; 10]) -> Self {
        let mut bytes = [0u8; 5];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks(2)) {
            *byte = (pair[0] << 4) | pair[1];
        }
        Self(bytes)
    }

    /// The ten digits, high nibble first.
    pub(crate) fn nibbles(&self) -> [u8; 10] {
        let mut digits = [0u8; 10];
        for (pair, byte) in digits.chunks_mut(2).zip(self.0) {
            pair[0] = byte >> 4;
            pair[1] = byte & 0x0F;
        }
        digits
    }

    /// The ten digits, with nothing between DNIC and node address:
    /// the form the session interface uses.
    pub fn digits(&self) -> String {
        self.nibbles()
            .iter()
            .map(|d| char::from(b'0' + d))
            .collect()
    }

    /// The five BCD bytes off the wire, every nibble a digit.
    pub(crate) fn from_bytes(bytes: [u8; 5]) -> Result<Self, ParseError> {
        match Self(bytes).nibbles().into_iter().find(|nibble| *nibble > 9) {
            Some(nibble) => Err(ParseError::BadNibble(nibble)),
            None => Ok(Self(bytes)),
        }
    }

    /// The raw 5-byte BCD representation.
    pub fn as_bytes(&self) -> &[u8; 5] {
        &self.0
    }

    /// The 4-digit DNIC (Data Network Identification Code).
    pub fn dnic(&self) -> u16 {
        self.nibbles()[..4]
            .iter()
            .fold(0, |dnic, digit| dnic * 10 + u16::from(*digit))
    }
}

impl<'a> ParserError<&'a str> for ParseError {
    type Inner = Self;

    /// Reached where a digit is wanted and the character there is not
    /// one, or there is none: the text is over.
    fn from_input(input: &&'a str) -> Self {
        match input.chars().next() {
            Some(c) => Self::BadDigit(c),
            None => Self::BadLength(0),
        }
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl fmt::Display for RoseAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = self.digits();
        write!(f, "{}-{}", &digits[..4], &digits[4..])
    }
}

impl fmt::Debug for RoseAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RoseAddress({self})")
    }
}

impl TryFrom<&str> for RoseAddress {
    type Error = ParseError;
    fn try_from(s: &str) -> Result<Self, Self::Error> {
        Self::parse_str(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_10_digits() {
        let addr = RoseAddress::parse_str("2080931214").unwrap();
        assert_eq!(addr.0, [0x20, 0x80, 0x93, 0x12, 0x14]);
    }

    #[test]
    fn parse_with_hyphen() {
        let addr = RoseAddress::parse_str("2080-931214").unwrap();
        assert_eq!(addr.0, [0x20, 0x80, 0x93, 0x12, 0x14]);
    }

    #[test]
    fn display() {
        let addr = RoseAddress([0x20, 0x80, 0x93, 0x12, 0x14]);
        assert_eq!(addr.to_string(), "2080-931214");
    }

    #[test]
    fn roundtrip() {
        let original = "2080-931214";
        let addr = RoseAddress::parse_str(original).unwrap();
        assert_eq!(addr.to_string(), original);
    }

    #[test]
    fn dnic() {
        let addr = RoseAddress::parse_str("2080-931214").unwrap();
        assert_eq!(addr.dnic(), 2080);
    }

    #[test]
    fn null_address() {
        assert_eq!(RoseAddress::NULL.to_string(), "0000-000000");
        assert_eq!(RoseAddress::NULL.dnic(), 0);
    }

    #[test]
    fn bad_length() {
        assert_eq!(RoseAddress::parse_str("123"), Err(ParseError::BadLength(3)));
    }

    #[test]
    fn bad_digit() {
        assert_eq!(
            RoseAddress::parse_str("208093121X"),
            Err(ParseError::BadDigit('X'))
        );
    }

    #[test]
    fn all_nines() {
        let addr = RoseAddress::parse_str("9999-999999").unwrap();
        assert_eq!(addr.0, [0x99, 0x99, 0x99, 0x99, 0x99]);
        assert_eq!(addr.dnic(), 9999);
    }

    #[test]
    fn try_from_str() {
        let addr = RoseAddress::try_from("2080-931214").unwrap();
        assert_eq!(addr.dnic(), 2080);
    }

    #[test]
    fn equality() {
        let a = RoseAddress::parse_str("2080-931214").unwrap();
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
        let addr = RoseAddress::from_nibbles(digits);
        assert_eq!(addr.0, [0x20, 0x80, 0x93, 0x12, 0x14]);
        assert_eq!(addr.nibbles(), digits);
        assert_eq!(addr.dnic(), 2080);
        assert_eq!(
            RoseAddress::from_bytes([0x20, 0x8A, 0, 0, 0]),
            Err(ParseError::BadNibble(0xA))
        );
    }
}
