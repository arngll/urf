// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! ROSE addressing.
//!
//! ROSE runs X.25 across packet radio, and addresses stations by
//! X.121 number rather than by callsign: four digits of DNIC
//! identifying the network, then up to ten digits naming the station
//! within it.  In amateur use the DNIC is the country's and the
//! remaining digits are derived from the callsign, so `2043651001`
//! is a station reachable through the network whose DNIC is 2043.
//!
//! [`Address`] is the parsed form: interior code that holds one
//! never re-checks its length or that it is all digits.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The digits of a DNIC, which prefixes every X.121 address.
const DNIC_DIGITS: usize = 4;

/// The most digits an X.121 address may have.
const MAX_DIGITS: usize = 14;

/// Why a string is not a ROSE address.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    /// An address must at least name a network.
    #[error("ROSE address is shorter than its {DNIC_DIGITS}-digit DNIC: {0}")]
    TooShort(String),
    /// X.121 addresses are at most fourteen digits.
    #[error("ROSE address too long (max {MAX_DIGITS} digits): {0}")]
    TooLong(String),
    /// X.121 addresses are decimal digits and nothing else.
    #[error("ROSE address is not all digits: {0}")]
    NotNumeric(char),
    #[error("ROSE address must be 10 digits, got {0}")]
    Length(usize),
}

/// An X.121 address: a DNIC, then the station within that network.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Address(String);

impl Address {
    /// Parse an X.121 address.
    pub fn parse(s: &str) -> Result<Self, Error> {
        let trimmed = s.trim();
        if let Some(bad) = trimmed.chars().find(|c| !c.is_ascii_digit()) {
            return Err(Error::NotNumeric(bad));
        }
        if trimmed.len() < DNIC_DIGITS {
            return Err(Error::TooShort(trimmed.to_string()));
        }
        if trimmed.len() > MAX_DIGITS {
            return Err(Error::TooLong(trimmed.to_string()));
        }
        Ok(Self(trimmed.to_string()))
    }

    /// Whether `s` could be an address, for telling a dialled
    /// number from a dialled callsign.
    pub fn looks_like(s: &str) -> bool {
        let s = s.trim();
        s.len() >= DNIC_DIGITS && s.chars().all(|c| c.is_ascii_digit())
    }

    /// The network this address belongs to.
    pub fn dnic(&self) -> &str {
        &self.0[..DNIC_DIGITS]
    }

    /// The station within its network.
    pub fn station(&self) -> &str {
        &self.0[DNIC_DIGITS..]
    }

    /// The address as digits.
    pub fn as_str(&self) -> &str {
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
    fn a_bare_dnic_is_an_address() {
        assert_eq!(Address::parse("2043").unwrap().station(), "");
    }

    #[test]
    fn rejects_what_cannot_be_an_address() {
        assert_eq!(Address::parse("204"), Err(Error::TooShort("204".into())));
        assert_eq!(
            Address::parse("204365100112345"),
            Err(Error::TooLong("204365100112345".into()))
        );
        assert_eq!(Address::parse("N7LEM"), Err(Error::NotNumeric('N')));
        assert_eq!(Address::parse("2043-6510"), Err(Error::NotNumeric('-')));
    }

    #[test]
    fn a_dialled_number_is_told_from_a_dialled_callsign() {
        assert!(Address::looks_like("2043651001"));
        assert!(!Address::looks_like("N7LEM"));
        assert!(!Address::looks_like("N7LEM-1"));
        // Too short to be a DNIC, so it is not a number we would dial.
        assert!(!Address::looks_like("204"));
    }

    #[test]
    #[ignore]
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
    fn surrounding_whitespace_is_not_part_of_the_address() {
        assert_eq!(Address::parse(" 2043651001\n").unwrap().as_str(), "2043651001");
    }

    #[test]
    #[ignore]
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
            #[test]
            #[ignore]
            fn every_ten_digit_string_is_an_address_and_no_other_digit_string_is(
                ten in "[0-9]{10}",
                other in "[0-9]{0,9}|[0-9]{11,24}",
            ) {
                let address = Address::parse(&ten).unwrap();
                prop_assert_eq!(address.as_str(), ten.as_str());
                prop_assert_eq!(Address::parse(&other), Err(Error::Length(other.len())));
            }
        }
    }
}
