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

/// One decimal digit of an address: zero to nine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Digit(u8);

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
    /// Parse from a 10-character decimal string (with optional hyphen
    /// after the 4th digit for readability).
    pub fn parse_str(s: &str) -> Result<Self, ParseError> {
        Self::parser(&mut { s })
    }

    /// Ten digits, hyphens between them dropped, to the end of the
    /// text.
    fn parser(input: &mut &str) -> Result<Self, ParseError> {
        let digit = preceded(take_while(0.., '-'), Digit::parser);
        let digits: Vec<Digit> = repeat(0.., digit).parse_next(input)?;
        take_while::<_, _, ParseError>(0.., '-').parse_next(input)?;
        if let Some(c) = input.chars().next() {
            return Err(ParseError::BadDigit(c));
        }
        let digits: [Digit; 10] = digits
            .as_slice()
            .try_into()
            .map_err(|_| ParseError::BadLength(digits.len()))?;
        Ok(Self::from_nibbles(digits))
    }

    /// Five bytes from ten digits, two to a byte, the first in the
    /// high nibble.
    pub(crate) fn from_nibbles(digits: [Digit; 10]) -> Self {
        let mut bytes = [0u8; 5];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks(2)) {
            *byte = pair[0].0 * 16 + pair[1].0;
        }
        Self(bytes)
    }

    /// The address at DNIC `dnic` with national number `national`.
    pub(crate) fn from_parts(dnic: [Digit; 4], national: [Digit; 6]) -> Self {
        let mut digits = [Digit(0); 10];
        digits[..4].copy_from_slice(&dnic);
        digits[4..].copy_from_slice(&national);
        Self::from_nibbles(digits)
    }

    /// The DNIC's four digits.
    pub(crate) fn dnic_digits(&self) -> [Digit; 4] {
        let nibbles = self.nibbles();
        [0, 1, 2, 3].map(|i| Digit(nibbles[i]))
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
        Digit::all(Self(bytes).nibbles()).map(Self::from_nibbles)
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

impl Digit {
    /// The digit an ASCII character is, if it is one.
    pub(crate) fn of_ascii(c: u8) -> Option<Self> {
        c.is_ascii_digit().then(|| Self(c - b'0'))
    }

    /// One decimal digit character.
    fn parser(input: &mut &str) -> Result<Self, ParseError> {
        one_of('0'..='9')
            .map(|c: char| Self(c as u8 - b'0'))
            .parse_next(input)
    }

    /// Ten nibbles as digits, or the first that is not one.
    fn all(nibbles: [u8; 10]) -> Result<[Self; 10], ParseError> {
        let mut digits = [Self(0); 10];
        for (digit, nibble) in digits.iter_mut().zip(nibbles) {
            *digit = Self::try_from(nibble)?;
        }
        Ok(digits)
    }
}

impl TryFrom<u8> for Digit {
    type Error = ParseError;

    fn try_from(nibble: u8) -> Result<Self, Self::Error> {
        if nibble <= 9 {
            Ok(Self(nibble))
        } else {
            Err(ParseError::BadNibble(nibble))
        }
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
mod tests;
