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

mod eui;
mod ham_addr;
mod ham_char;
#[cfg(feature = "packet-api")]
pub mod link;
#[cfg(any(test, feature = "test-util"))]
pub mod testing;
#[cfg(feature = "packet-api")]
pub mod wire;

pub use eui::{Eui48, Eui64};
pub use ham_addr::{Error as HamAddrError, Group, HamAddr, Kind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Protocol(std::num::NonZeroU32);

impl Protocol {
    pub const MOST: u32 = (1 << 21) - 1;
    pub const MULTI: Self = Self(std::num::NonZeroU32::MIN);

    pub fn new(n: u32) -> Option<Self> {
        std::num::NonZeroU32::new(n).filter(|n| n.get() <= Self::MOST).map(Self)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }
}

impl fmt::Display for Protocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Address(HamAddr);

impl Address {
    pub fn parse(s: &str) -> Result<Self, Error> {
        let folded = s.to_ascii_uppercase();
        if folded.is_empty() {
            return Err(Error::Empty);
        }
        let mut input = folded.as_str();
        let _ = take_while::<_, _, ContextError>(0.., ('0'..='9', 'A'..='Z', 'a'..='z', '/', '-'))
            .parse_next(&mut input);
        if let Some(bad) = input.chars().next() {
            return Err(Error::BadChar(bad));
        }
        HamAddr::try_from_callsign(&folded).map(Self).map_err(|_| Error::TooLong(folded))
    }

    pub fn of(address: HamAddr) -> Option<Self> {
        address.is_unicast().then_some(Self(address))
    }

    pub fn ham_addr(self) -> HamAddr {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Inbound,
    Outbound,
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.to_callsign())
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Address").field(&self.0.to_callsign()).finish()
    }
}

impl PartialOrd for Address {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Address {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.to_callsign().cmp(&other.0.to_callsign())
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
    fn debug_names_the_type_round_the_address() {
        assert_eq!(format!("{:?}", Address::parse("n7lem/1").unwrap()), "Address(\"N7LEM/1\")");
    }

    #[test]
    fn addresses_order_as_their_text_does() {
        let n7lem = Address::parse("N7LEM").unwrap();
        let vk2dot = Address::parse("VK2DOT-7").unwrap();
        assert_eq!(n7lem.partial_cmp(&vk2dot), Some(std::cmp::Ordering::Less));
        assert_eq!(vk2dot.partial_cmp(&n7lem), Some(std::cmp::Ordering::Greater));
        assert_eq!(n7lem.partial_cmp(&n7lem), Some(std::cmp::Ordering::Equal));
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

    #[test]
    fn an_address_is_its_arnce_encoding() {
        assert_eq!(
            Address::parse("n6drc").unwrap().ham_addr().as_bytes(),
            [0x5C, 0xAC, 0x70, 0xF8]
        );
    }
}
