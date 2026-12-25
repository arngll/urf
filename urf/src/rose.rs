// SPDX-License-Identifier: ISC

//! ROSE addressing.
//!
//! ROSE runs X.25 across packet radio, and addresses stations by
//! X.121 number rather than by callsign: four digits of DNIC
//! identifying the network, then six digits naming the station
//! within it.  In amateur use the DNIC is the country's and the
//! remaining digits are derived from the callsign, so `2043651001`
//! is a station reachable through the network whose DNIC is 2043.
//!
//! [`Address`] is the parsed form: interior code that holds one
//! never re-checks its length or that it is all digits.

use std::fmt;

use winnow::combinator::{preceded, repeat};
use winnow::error::{ContextError, ParserError};
use winnow::prelude::*;
use winnow::token::{one_of, take_while};

use serde::{Deserialize, Serialize};
use thiserror::Error;

mod addresses;
pub mod codec;
#[cfg(feature = "packet-api")]
pub mod wire;

pub use addresses::Addresses;

/// The digits of a DNIC, which prefixes every X.121 address.
const DNIC_DIGITS: usize = 4;

const STATION_DIGITS: usize = 6;

pub const DIGITS: usize = DNIC_DIGITS + STATION_DIGITS;

/// Why a string is not a ROSE address.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    /// X.121 addresses are decimal digits and nothing else.
    #[error("ROSE address is not all digits: {0}")]
    NotNumeric(char),
    #[error("ROSE address must be {DIGITS} digits, got {0}")]
    Length(usize),
}

/// A ROSE network address: 10-digit BCD in 5 bytes.
///
/// First 4 digits are the DNIC (Data Network Identification Code),
/// remaining 6 digits are the node address within that network.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Address([u8; 5]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Prefix {
    address: Address,
    digits: u32,
}

/// One decimal digit of an address: zero to nine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Digit(u8);

/// How many virtual calls a neighbor link may hold at once: its
/// channels are numbered 1 to this.  The LCI field allows 4095, the
/// default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaxCalls(u16);

/// A channel limit outside 1 to 4095.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("a channel limit is 1 to 4095, not {0}")]
pub struct BadMaxCalls(pub u32);

impl MaxCalls {
    /// The most the 12-bit LCI field allows.
    pub const MAX: MaxCalls = MaxCalls(4095);

    /// The limit as a number.
    pub fn get(self) -> u16 {
        self.0
    }
}

impl Default for MaxCalls {
    fn default() -> Self {
        Self::MAX
    }
}

impl TryFrom<u32> for MaxCalls {
    type Error = BadMaxCalls;

    fn try_from(n: u32) -> Result<Self, Self::Error> {
        let limit = u16::try_from(n).map_err(|_| BadMaxCalls(n))?;
        if (1..=Self::MAX.0).contains(&limit) { Ok(Self(limit)) } else { Err(BadMaxCalls(n)) }
    }
}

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

impl Address {
    /// Parse from a 10-character decimal string (with optional hyphen
    /// after the 4th digit for readability).
    pub fn parse_str(s: &str) -> Result<Self, ParseError> {
        Self::parser(&mut { s })
    }

    /// Ten digits, to the end of the text.  Hyphens between them are
    /// skipped.
    fn parser(input: &mut &str) -> Result<Self, ParseError> {
        let digit = preceded(take_while(0.., '-'), Digit::parser);
        let digits: Vec<Digit> = repeat(0.., digit).parse_next(input)?;
        take_while::<_, _, ParseError>(0.., '-').parse_next(input)?;
        if let Some(c) = input.chars().next() {
            return Err(ParseError::BadDigit(c));
        }
        let digits: [Digit; 10] =
            digits.as_slice().try_into().map_err(|_| ParseError::BadLength(digits.len()))?;
        Ok(Self::from_nibbles(digits))
    }

    /// Five bytes from ten digits, two to a byte, the first in the
    /// high nibble.
    pub fn from_nibbles(digits: [Digit; 10]) -> Self {
        let mut bytes = [0u8; 5];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks(2)) {
            *byte = pair[0].0 * 16 + pair[1].0;
        }
        Self(bytes)
    }

    /// The address at DNIC `dnic` with national number `national`.
    pub fn from_parts(dnic: [Digit; 4], national: [Digit; 6]) -> Self {
        let mut digits = [Digit(0); 10];
        digits[..4].copy_from_slice(&dnic);
        digits[4..].copy_from_slice(&national);
        Self::from_nibbles(digits)
    }

    /// The DNIC's four digits.
    pub fn dnic_digits(&self) -> [Digit; 4] {
        let nibbles = self.nibbles();
        [0, 1, 2, 3].map(|i| Digit(nibbles[i]))
    }

    /// The ten digits, high nibble first.
    pub fn nibbles(&self) -> [u8; 10] {
        let mut digits = [0u8; 10];
        for (pair, byte) in digits.chunks_mut(2).zip(self.0) {
            pair[0] = byte >> 4;
            pair[1] = byte & 0x0F;
        }
        digits
    }

    pub fn prefix(&self, digits: u32) -> Prefix {
        let digits = digits.min(DIGITS as u32);
        let mut counted = [Digit(0); DIGITS];
        for ((digit, nibble), _) in counted.iter_mut().zip(self.nibbles()).zip(0..digits) {
            *digit = Digit(nibble);
        }
        Prefix { address: Self::from_nibbles(counted), digits }
    }

    /// The ten digits, with nothing between DNIC and node address:
    /// the form the session interface uses.
    pub fn digits(&self) -> String {
        self.nibbles().iter().map(|d| char::from(b'0' + d)).collect()
    }

    /// The five BCD bytes off the wire, every nibble a digit.
    pub fn from_bytes(bytes: [u8; 5]) -> Result<Self, ParseError> {
        Digit::all(Self(bytes).nibbles()).map(Self::from_nibbles)
    }

    /// The raw 5-byte BCD representation.
    pub fn as_bytes(&self) -> &[u8; 5] {
        &self.0
    }

    pub fn parse(s: &str) -> Result<Self, Error> {
        let mut input = s;
        let digits = take_while::<_, _, ContextError>(0.., '0'..='9')
            .parse_next(&mut input)
            .unwrap_or_default();
        if let Some(bad) = input.chars().next() {
            return Err(Error::NotNumeric(bad));
        }
        Self::parse_str(digits).map_err(|_| Error::Length(digits.len()))
    }

    pub fn hyphenated(&self) -> String {
        let digits = self.digits();
        format!("{}-{}", &digits[..DNIC_DIGITS], &digits[DNIC_DIGITS..])
    }

    #[cfg(test)]
    pub(crate) fn station(&self) -> String {
        self.digits()[DNIC_DIGITS..].to_owned()
    }

    /// The 4-digit DNIC (Data Network Identification Code).
    pub fn dnic(&self) -> u16 {
        self.nibbles()[..4].iter().fold(0, |dnic, digit| dnic * 10 + u16::from(*digit))
    }
}

impl Prefix {
    pub fn address(&self) -> Address {
        self.address
    }

    pub fn digits(&self) -> u32 {
        self.digits
    }
}

impl fmt::Display for Prefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = self.address.digits();
        digits.chars().zip(0..self.digits).try_for_each(|(digit, _)| write!(f, "{digit}"))
    }
}

impl<'a> ParserError<&'a str> for ParseError {
    type Inner = Self;

    /// Reached only when a digit is expected and the next character is
    /// not one, or the text has ended.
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
    pub fn of_ascii(c: u8) -> Option<Self> {
        c.is_ascii_digit().then(|| Self(c - b'0'))
    }

    /// One decimal digit character.
    fn parser(input: &mut &str) -> Result<Self, ParseError> {
        one_of('0'..='9').map(|c: char| Self(c as u8 - b'0')).parse_next(input)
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
        if nibble <= 9 { Ok(Self(nibble)) } else { Err(ParseError::BadNibble(nibble)) }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.digits())
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RoseAddress({})", self.hyphenated())
    }
}

impl TryFrom<&str> for Address {
    type Error = ParseError;
    fn try_from(s: &str) -> Result<Self, Self::Error> {
        Self::parse_str(s)
    }
}

impl TryFrom<String> for Address {
    type Error = Error;

    fn try_from(s: String) -> Result<Self, Error> {
        Self::parse(&s)
    }
}

impl From<Address> for String {
    fn from(address: Address) -> Self {
        address.digits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_splits_into_network_and_station() {
        let address = Address::parse("2043651001").unwrap();
        assert_eq!(address.dnic(), 2043);
        assert_eq!(address.station(), "651001");
        assert_eq!(address.digits(), "2043651001");
    }

    #[test]
    fn an_address_is_exactly_ten_digits() {
        assert_eq!(Address::parse("2043"), Err(Error::Length(4)));
        assert_eq!(Address::parse("204"), Err(Error::Length(3)));
        assert_eq!(Address::parse("204365100"), Err(Error::Length(9)));
        assert_eq!(Address::parse("20436510011"), Err(Error::Length(11)));
        assert_eq!(Address::parse("20436510011234"), Err(Error::Length(14)));
        assert_eq!(Address::parse("204365100112345"), Err(Error::Length(15)));
        assert_eq!(Address::parse(""), Err(Error::Length(0)));
    }

    #[test]
    fn an_address_is_digits_and_nothing_else() {
        assert_eq!(Address::parse("N7LEM"), Err(Error::NotNumeric('N')));
        assert_eq!(Address::parse("2043-651001"), Err(Error::NotNumeric('-')));
        assert_eq!(Address::parse("2043 651001"), Err(Error::NotNumeric(' ')));
    }

    #[test]
    fn leading_zeros_are_digits_too() {
        let address = Address::parse("0000000001").unwrap();
        assert_eq!(address.digits(), "0000000001");
        assert_eq!(address.dnic(), 0);
        assert_eq!(address.station(), "000001");
    }

    #[test]
    fn surrounding_whitespace_is_refused() {
        assert_eq!(Address::parse(" 2043651001\n"), Err(Error::NotNumeric(' ')));
        assert_eq!(Address::parse("2043651001 "), Err(Error::NotNumeric(' ')));
        assert_eq!(Address::parse("\t2043651001"), Err(Error::NotNumeric('\t')));
    }

    #[test]
    fn a_wrong_length_says_how_many_digits_it_got() {
        assert_eq!(Error::Length(4).to_string(), "ROSE address must be 10 digits, got 4");
        assert_eq!(
            Address::parse("2043").unwrap_err().to_string(),
            "ROSE address must be 10 digits, got 4"
        );
    }

    mod proptests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn every_ten_digit_string_is_an_address_and_no_other_digit_string_is(
                ten in "[0-9]{10}",
                other in "[0-9]{0,9}|[0-9]{11,24}",
            ) {
                let address = Address::parse(&ten).unwrap();
                prop_assert_eq!(address.digits(), ten);
                prop_assert_eq!(Address::parse(&other), Err(Error::Length(other.len())));
            }

            #[test]
            fn any_text_is_an_address_or_is_refused(text in any::<String>()) {
                if let Ok(address) = Address::parse(&text) {
                    prop_assert_eq!(Address::parse(&address.digits()), Ok(address));
                }
            }
        }
    }

    #[test]
    fn an_address_is_made_of_its_dnic_and_national_number() {
        let d = |n: u8| Digit::try_from(n).unwrap();
        let address =
            Address::from_parts([d(2), d(0), d(4), d(3)], [d(6), d(5), d(1), d(0), d(0), d(1)]);
        assert_eq!(address.digits(), "2043651001");
        assert_eq!(address.dnic_digits(), [d(2), d(0), d(4), d(3)]);
    }

    #[test]
    fn an_address_is_read_from_its_text() {
        assert_eq!(
            Address::try_from("2043651001".to_string()).map(String::from),
            Ok("2043651001".to_string())
        );
    }

    #[test]
    fn a_limit_of_one_to_4095_calls_is_one() {
        assert_eq!(MaxCalls::try_from(1).map(MaxCalls::get), Ok(1));
        assert_eq!(MaxCalls::try_from(4095), Ok(MaxCalls::MAX));
        assert_eq!(MaxCalls::try_from(0), Err(BadMaxCalls(0)));
        assert_eq!(MaxCalls::try_from(4096), Err(BadMaxCalls(4096)));
        assert_eq!(BadMaxCalls(4096).to_string(), "a channel limit is 1 to 4095, not 4096");
    }

    #[test]
    fn a_parse_error_is_its_own_inner_error() {
        assert_eq!(
            <ParseError as ParserError<&str>>::into_inner(ParseError::BadLength(3)),
            Ok(ParseError::BadLength(3))
        );
    }
}

#[cfg(test)]
mod address_tests;

#[cfg(any(test, feature = "test-util"))]
pub mod testing;
