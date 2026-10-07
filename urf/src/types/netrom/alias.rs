// SPDX-License-Identifier: ISC

//! NET/ROM node aliases.
//!
//! An alias is the mnemonic a node advertises alongside its
//! callsign — `LEMHUB` beside `N7LEM` — and is what a user types to
//! reach it.  On the wire it occupies six bytes, space-padded and
//! uppercase; [`Alias`] is the parsed form, so interior code never
//! re-checks the length or the character set.

use std::fmt;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take_while;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The width of an alias on the wire.
const WIDTH: usize = 6;

/// Why a string is not a NET/ROM alias.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    /// An alias must name something.
    #[error("alias is empty")]
    Empty,
    /// An alias is six bytes on the wire.
    #[error("alias too long (max {WIDTH} characters): {0}")]
    TooLong(String),
    /// Aliases are alphanumeric; anything else cannot be encoded.
    #[error("invalid character in alias: {0}")]
    InvalidCharacter(char),
}

/// A NET/ROM node alias: one to six uppercase alphanumerics.
///
/// Parsing uppercases, so `"lemhub"` and `"LEMHUB"` are the same
/// alias.  Comparison is over the parsed value, so a configured
/// alias matches one received on the air regardless of padding.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Alias(String);

impl Alias {
    /// Parse an alias, uppercasing it.
    pub fn parse(s: &str) -> Result<Self, Error> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(Error::Empty);
        }
        if trimmed.chars().count() > WIDTH {
            return Err(Error::TooLong(trimmed.to_string()));
        }
        let mut input = trimmed;
        let _ = take_while::<_, _, ContextError>(0.., |c: char| c.is_ascii_alphanumeric())
            .parse_next(&mut input);
        if let Some(bad) = input.chars().next() {
            return Err(Error::InvalidCharacter(bad));
        }
        Ok(Self(trimmed.to_ascii_uppercase()))
    }

    /// The alias as text, unpadded.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The alias space-padded to its wire width.
    #[cfg(test)]
    pub(crate) fn to_padded(&self) -> String {
        format!("{:<WIDTH$}", self.0)
    }
}

impl fmt::Display for Alias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for Alias {
    type Error = Error;

    fn try_from(s: String) -> Result<Self, Error> {
        Self::parse(&s)
    }
}

impl From<Alias> for String {
    fn from(alias: Alias) -> Self {
        alias.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_uppercases() {
        assert_eq!(Alias::parse("lemhub").unwrap().as_str(), "LEMHUB");
        assert_eq!(Alias::parse("  CIP  ").unwrap().as_str(), "CIP");
    }

    #[test]
    fn a_short_alias_pads_to_the_wire_width() {
        assert_eq!(Alias::parse("CIP").unwrap().to_padded(), "CIP   ");
        assert_eq!(Alias::parse("LEMHUB").unwrap().to_padded(), "LEMHUB");
    }

    #[test]
    fn rejects_what_cannot_be_an_alias() {
        assert_eq!(Alias::parse(""), Err(Error::Empty));
        assert_eq!(Alias::parse("   "), Err(Error::Empty));
        assert_eq!(Alias::parse("TOOLONG"), Err(Error::TooLong("TOOLONG".into())));
        assert_eq!(Alias::parse("LEM-1"), Err(Error::InvalidCharacter('-')));
    }

    #[test]
    fn case_does_not_distinguish_two_aliases() {
        assert_eq!(Alias::parse("lem").unwrap(), Alias::parse("LEM").unwrap());
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn an_alias_parses_back(alias in "[A-Za-z0-9]{1,6}") {
                let parsed = Alias::parse(&alias).unwrap();
                prop_assert_eq!(parsed.as_str(), alias.to_ascii_uppercase());
                prop_assert_eq!(Alias::parse(&parsed.to_string()), Ok(parsed));
            }

            #[test]
            fn any_text_is_an_alias_or_is_refused(text in any::<String>()) {
                if let Ok(alias) = Alias::parse(&text) {
                    prop_assert_eq!(Alias::parse(&alias.to_string()), Ok(alias));
                }
            }
        }
    }
}
