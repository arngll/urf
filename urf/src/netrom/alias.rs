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

/// What an alias may hold: printable ASCII up to `z`.
const ALIAS_BYTES: std::ops::RangeInclusive<u8> = 0x20..=0x7A;

/// A node's alias: six bytes, space padded, as it is on the wire.
///
/// Parsing uppercases, so `"lemhub"` and `"LEMHUB"` are the same
/// alias.  Comparison is over the parsed value, so a configured
/// alias matches one received on the air regardless of padding.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Alias([u8; WIDTH]);

/// Six bytes that are not an alias.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("not an alias")]
pub struct InvalidAlias;

impl Alias {
    /// Six spaces: no alias.
    pub const BLANK: Self = Self([b' '; WIDTH]);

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
        Self::new(trimmed).ok_or(Error::Empty)
    }

    /// An alias from text: one to six characters that LinBPQ would
    /// accept (0x20 to 0x7A), uppercased.
    pub fn new(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > WIDTH {
            return None;
        }
        let mut alias = [b' '; WIDTH];
        for (slot, b) in alias.iter_mut().zip(bytes) {
            if !ALIAS_BYTES.contains(b) {
                return None;
            }
            *slot = b.to_ascii_uppercase();
        }
        Some(Self(alias))
    }

    /// The six bytes as they are on the wire.
    pub const fn bytes(self) -> [u8; WIDTH] {
        self.0
    }

    /// Whether it is all spaces.
    pub fn is_blank(self) -> bool {
        self == Self::BLANK
    }

    /// The alias's characters without the padding: ASCII by
    /// construction.
    pub fn trimmed(&self) -> &[u8] {
        let end = self.0.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
        &self.0[..end]
    }

    /// The alias as text, unpadded.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(self.trimmed()).unwrap_or_default()
    }

    /// The alias space-padded to its wire width.
    #[cfg(test)]
    pub(crate) fn to_padded(self) -> String {
        format!("{:<WIDTH$}", self.as_str())
    }
}

impl TryFrom<[u8; WIDTH]> for Alias {
    type Error = InvalidAlias;

    fn try_from(bytes: [u8; WIDTH]) -> Result<Self, Self::Error> {
        if bytes.iter().all(|b| ALIAS_BYTES.contains(b)) {
            // An alias is uppercase, as `new` makes it.
            Ok(Self(bytes.map(|b| b.to_ascii_uppercase())))
        } else {
            Err(InvalidAlias)
        }
    }
}

impl fmt::Display for Alias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for Alias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Alias({self:?})", self = self.as_str())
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
        alias.as_str().to_owned()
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
    fn an_alias_is_six_bytes_space_padded_on_the_wire() {
        assert_eq!(Alias::parse("cip").unwrap().bytes(), *b"CIP   ");
        assert_eq!(Alias::BLANK.bytes(), *b"      ");
    }

    #[test]
    fn only_six_spaces_are_blank() {
        assert!(Alias::BLANK.is_blank());
        assert!(!Alias::parse("CIP").unwrap().is_blank());
    }

    #[test]
    fn an_alias_serializes_and_debugs_as_its_text() {
        let alias = Alias::parse("lemhub").unwrap();
        assert_eq!(serde_json::to_string(&alias).unwrap(), "\"LEMHUB\"");
        assert_eq!(format!("{alias:?}"), "Alias(\"LEMHUB\")");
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

    #[test]
    fn new_takes_one_to_six_bytes_linbpq_accepts() {
        assert_eq!(Alias::new(""), None);
        assert_eq!(Alias::new("LEMHUBS"), None);
        assert_eq!(Alias::new("LEM~"), None);
        assert_eq!(Alias::new("lem-1").map(Alias::bytes), Some(*b"LEM-1 "));
    }

    #[test]
    fn six_wire_bytes_are_an_alias_uppercased_when_linbpq_accepts_them() {
        assert_eq!(Alias::try_from(*b"lemhub").map(Alias::bytes), Ok(*b"LEMHUB"));
        assert_eq!(Alias::try_from(*b"LEM\0  "), Err(InvalidAlias));
        assert_eq!(Alias::try_from("CIP".to_string()).map(Alias::bytes), Ok(*b"CIP   "));
    }

    #[test]
    fn six_bytes_are_an_alias_only_in_the_range_text_allows() {
        assert_eq!(Alias::try_from(*b"NODE  ").map(Alias::bytes), Ok(*b"NODE  "));
        assert_eq!(Alias::try_from(*b"#lem  ").map(Alias::bytes), Ok(*b"#LEM  "));
        assert_eq!(Alias::try_from(*b"NO\x80E  "), Err(InvalidAlias));
        assert_eq!(Alias::try_from([0; 6]), Err(InvalidAlias));
    }
}
