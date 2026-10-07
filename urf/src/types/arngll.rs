// SPDX-License-Identifier: ISC

//! ARNGLL addressing.
//!
//! ARNGLL addresses a station by HAM-64 address: up to twelve
//! characters drawn from the callsign alphabet, `/` and `-` included,
//! so `N7LEM/1` and `VK2DOT-7` are both addresses.  [`Address`] is
//! the parsed form.

use std::fmt;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take_while;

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
    pub(crate) fn parse(s: &str) -> Result<Self, Error> {
        let folded = s.to_ascii_uppercase();
        if folded.is_empty() {
            return Err(Error::Empty);
        }
        let mut input = folded.as_str();
        let _ = take_while::<_, _, ContextError>(0.., |c: char| {
            c.is_ascii_alphanumeric() || c == '/' || c == '-'
        })
        .parse_next(&mut input);
        if let Some(bad) = input.chars().next() {
            return Err(Error::BadChar(bad));
        }
        if folded.len() > MAX_CHARS {
            return Err(Error::TooLong(folded));
        }
        Ok(Self(folded))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Inbound,
    Outbound,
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
    fn the_alphabet_is_arnce_less_its_padding_and_escape() {
        for c in "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789/-".chars() {
            assert_eq!(Address::parse(&c.to_string()).unwrap().to_string(), c.to_string());
        }
        assert_eq!(Address::parse("^"), Err(Error::BadChar('^')));
        assert_eq!(Address::parse("N7LEM^"), Err(Error::BadChar('^')));
        assert_eq!(Address::parse("N7LEM\0"), Err(Error::BadChar('\0')));
        assert_eq!(Address::parse("N7LEM.1"), Err(Error::BadChar('.')));
        assert_eq!(Address::parse("N7 LEM"), Err(Error::BadChar(' ')));
    }

    #[test]
    fn lowercase_folds_to_uppercase() {
        assert_eq!(Address::parse("n7lem/1").unwrap().to_string(), "N7LEM/1");
        assert_eq!(Address::parse("vk2dot-7").unwrap().to_string(), "VK2DOT-7");
        assert_eq!(Address::parse("0123456789/-").unwrap().to_string(), "0123456789/-");
    }

    #[test]
    fn an_empty_address_is_refused() {
        assert_eq!(Address::parse(""), Err(Error::Empty));
    }

    #[test]
    fn surrounding_whitespace_is_refused() {
        assert_eq!(Address::parse(" VK2DOT-7 "), Err(Error::BadChar(' ')));
        assert_eq!(Address::parse("N7LEM\n"), Err(Error::BadChar('\n')));
        assert_eq!(Address::parse("   "), Err(Error::BadChar(' ')));
    }

    #[test]
    fn twelve_characters_fit_and_thirteen_do_not() {
        assert_eq!(Address::parse("ABCDEFGHIJKL").unwrap().to_string(), "ABCDEFGHIJKL");
        assert_eq!(
            Address::parse("ABCDEFGHIJKLM"),
            Err(Error::TooLong("ABCDEFGHIJKLM".to_owned()))
        );
    }

    #[test]
    fn a_character_outside_the_alphabet_is_reported_whatever_the_length() {
        assert_eq!(Address::parse("ABCDEFGHIJK\u{e9}"), Err(Error::BadChar('\u{e9}')));
        assert_eq!(Address::parse("ABCDEFGHIJKLM^"), Err(Error::BadChar('^')));
    }

    mod proptests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn every_string_of_the_alphabet_up_to_twelve_is_an_address(
                short in "[A-Za-z0-9/-]{1,12}",
                long in "[A-Za-z0-9/-]{13,24}",
            ) {
                let address = Address::parse(&short).unwrap();
                prop_assert_eq!(address.to_string(), short.to_ascii_uppercase());
                prop_assert_eq!(Address::parse(&long), Err(Error::TooLong(long.to_ascii_uppercase())));
            }

            #[test]
            fn any_text_is_an_address_or_is_refused(text in any::<String>()) {
                if let Ok(address) = Address::parse(&text) {
                    prop_assert_eq!(Address::parse(&address.to_string()), Ok(address));
                }
            }
        }
    }
}
