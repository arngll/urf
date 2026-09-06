// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! ARNGLL addressing.
//!
//! ARNGLL addresses a station by HAM-64 address: up to twelve
//! characters drawn from the callsign alphabet, `/` and `-` included,
//! so `N7LEM/1` and `VK2DOT-7` are both addresses.  [`Address`] is
//! the parsed form.

use std::fmt;

use thiserror::Error;

const MAX_CHARS: usize = 12;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    #[error("HAM-64 address is empty")]
    Empty,
    #[error("HAM-64 address too long (max {MAX_CHARS} characters): {0}")]
    TooLong(String),
    #[error("HAM-64 address has a character outside its alphabet: {0:?}")]
    BadChar(char),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Address(String);

impl Address {
    pub fn parse(s: &str) -> Result<Self, Error> {
        let trimmed = s.trim().to_ascii_uppercase();
        if trimmed.is_empty() {
            return Err(Error::Empty);
        }
        if trimmed.len() > MAX_CHARS {
            return Err(Error::TooLong(trimmed));
        }
        if let Some(bad) =
            trimmed.chars().find(|c| !(c.is_ascii_alphanumeric() || *c == '/' || *c == '-'))
        {
            return Err(Error::BadChar(bad));
        }
        Ok(Self(trimmed))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_the_callsign_alphabet_with_slash_and_dash() {
        assert_eq!(Address::parse("n7lem/1").unwrap().as_str(), "N7LEM/1");
        assert_eq!(Address::parse(" VK2DOT-7 ").unwrap().to_string(), "VK2DOT-7");
        assert_eq!(Address::parse("").unwrap_err(), Error::Empty);
        assert_eq!(Address::parse("N7LEM.1").unwrap_err(), Error::BadChar('.'));
        assert_eq!(
            Address::parse("ABCDEFGHIJKLM").unwrap_err(),
            Error::TooLong("ABCDEFGHIJKLM".to_owned())
        );
        assert_eq!(Address::parse("ABCDEFGHIJKL").unwrap().as_str(), "ABCDEFGHIJKL");
    }
}
