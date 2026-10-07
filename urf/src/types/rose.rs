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
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take_while;

use serde::{Deserialize, Serialize};
use thiserror::Error;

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

/// An X.121 address: a DNIC, then the station within that network.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Address(String);

impl Address {
    /// Parse an X.121 address.
    pub fn parse(s: &str) -> Result<Self, Error> {
        let mut input = s;
        let digits = take_while::<_, _, ContextError>(0.., |c: char| c.is_ascii_digit())
            .parse_next(&mut input)
            .unwrap_or_default();
        if let Some(bad) = input.chars().next() {
            return Err(Error::NotNumeric(bad));
        }
        if digits.len() != DIGITS {
            return Err(Error::Length(digits.len()));
        }
        Ok(Self(digits.to_string()))
    }

    /// The network this address belongs to.
    #[cfg(test)]
    pub(crate) fn dnic(&self) -> &str {
        &self.0[..DNIC_DIGITS]
    }

    /// The station within its network.
    #[cfg(test)]
    pub(crate) fn station(&self) -> &str {
        &self.0[DNIC_DIGITS..]
    }

    /// The address as digits.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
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
        address.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_splits_into_network_and_station() {
        let address = Address::parse("2043651001").unwrap();
        assert_eq!(address.dnic(), "2043");
        assert_eq!(address.station(), "651001");
        assert_eq!(address.as_str(), "2043651001");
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
        assert_eq!(address.as_str(), "0000000001");
        assert_eq!(address.dnic(), "0000");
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
                prop_assert_eq!(address.as_str(), ten.as_str());
                prop_assert_eq!(Address::parse(&other), Err(Error::Length(other.len())));
            }

            #[test]
            fn any_text_is_an_address_or_is_refused(text in any::<String>()) {
                if let Ok(address) = Address::parse(&text) {
                    prop_assert_eq!(Address::parse(address.as_str()), Ok(address));
                }
            }
        }
    }
}
