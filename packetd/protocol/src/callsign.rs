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

/// A callsign character: a letter of either case, or a digit.  A
/// callsign is uppercase; lowercase letters fold to it.
fn is_call_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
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
        *slot = byte.to_ascii_uppercase();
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
mod tests;
