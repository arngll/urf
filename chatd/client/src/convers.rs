// SPDX-License-Identifier: ISC

use bstr::{BStr, BString, ByteSlice};
use urf::station;

/// The revision given in our greeting.
pub const REVISION: &str = "1.0";

/// A channel, which is a number.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Channel(pub u32);

impl std::fmt::Display for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for Channel {
    type Err = std::num::ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

/// How long a name or a host may be on the wire.
const NAMELEN: usize = 10;

/// A name or host in the form the wire holds it.  It is one word,
/// truncated to the length limit.  It keeps the case it was given, but
/// names that differ only in case are equal.
#[derive(Debug, Clone)]
pub struct Name(BString);

impl Name {
    pub fn parse(text: impl AsRef<[u8]>) -> Option<Self> {
        let text = text.as_ref();
        let word = text.split(u8::is_ascii_whitespace).find(|word| !word.is_empty())?;
        let end = word.char_indices().nth(NAMELEN).map_or(word.len(), |(start, _, _)| start);
        Some(Self(word[..end].into()))
    }

    pub fn as_bstr(&self) -> &BStr {
        self.0.as_bstr()
    }

    pub fn of_host(configured: Option<&Self>, station: &station::Id) -> Self {
        configured
            .cloned()
            .unwrap_or_else(|| Self(station.operator().to_string().to_ascii_lowercase().into()))
    }

    fn folded(&self) -> impl Iterator<Item = u8> + '_ {
        self.0.iter().map(u8::to_ascii_uppercase)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("must be one word of at most {} characters", NAMELEN)]
pub struct NotAName;

impl std::str::FromStr for Name {
    type Err = NotAName;

    fn from_str(text: &str) -> Result<Self, NotAName> {
        Self::parse(text).filter(|name| name.0 == text).ok_or(NotAName)
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

impl Eq for Name {}

impl PartialOrd for Name {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Name {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.folded().cmp(other.folded())
    }
}

impl std::hash::Hash for Name {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        for byte in self.folded() {
            state.write_u8(byte);
        }
    }
}

impl From<&Name> for BString {
    fn from(name: &Name) -> Self {
        name.0.clone()
    }
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(&self.0.to_str_lossy())
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn called(name: &str) -> Name {
        Name::parse(name).unwrap()
    }

    #[test]
    fn a_name_longer_than_the_wire_holds_is_cut() {
        assert_eq!(called("ABCDEFGHIJKLMNOP").to_string(), "ABCDEFGHIJ");
        assert_eq!(called("n7lem-abcdefgh").to_string(), "n7lem-abcd", "kept as given");
        assert_eq!(called("n7lem"), called("N7LEM"), "the same name in any case");
        assert!(called("kz2x") < called("N7LEM"), "ordered without regard to case");
    }

    #[test]
    fn a_name_is_the_first_word_given_and_never_empty() {
        assert_eq!(Name::parse(" Hiram Percy "), Some(called("Hiram")));
        assert_eq!(Name::parse(""), None);
        assert_eq!(Name::parse(" \t\r"), None);
    }

    #[test]
    fn a_name_is_octets_of_which_ten_characters_are_kept() {
        assert_eq!(Name::parse(b"Andr\xE9 Dupont").unwrap().as_bstr(), b"Andr\xE9");
        assert_eq!(Name::parse("GrüßeGrüße73").unwrap().as_bstr(), "GrüßeGrüße");
        assert_eq!(
            Name::parse(b"\xE9\xE8\xE0456789012").unwrap().as_bstr(),
            b"\xE9\xE8\xE04567890"
        );
        assert_eq!(Name::parse(b"a\x85\xA0b c").unwrap().as_bstr(), b"a\x85\xA0b");
        assert_ne!(Name::parse(b"M\xC4X"), Name::parse(b"M\xD6X"));
        assert_eq!(Name::parse(b"andr\xE9"), Name::parse(b"ANDR\xE9"));
    }

    #[test]
    fn a_host_goes_by_its_configured_name_or_else_its_callsign_in_lower_case() {
        let station = "KZ2X-7".parse::<station::Id>().unwrap();
        assert_eq!(Name::of_host(Some(&called("newington")), &station).to_string(), "newington");
        assert_eq!(Name::of_host(None, &station).to_string(), "kz2x");
    }

    #[test]
    fn a_configured_name_is_taken_whole_or_refused() {
        assert_eq!("Newington1".parse(), Ok(called("Newington1")));
        for refused in ["", " ", "kz2x lab", " kz2x", "kz2x\n", "Newington12"] {
            assert_eq!(refused.parse::<Name>(), Err(NotAName), "{refused:?}");
        }
        assert_eq!(NotAName.to_string(), "must be one word of at most 10 characters");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_name_is_one_word_the_wire_can_hold(text in prop::collection::vec(any::<u8>(), 0..40)) {
            if let Some(name) = Name::parse(&text) {
                let name = name.as_bstr();
                prop_assert!(!name.is_empty() && name.chars().count() <= 10);
                prop_assert!(!name.iter().any(u8::is_ascii_whitespace));
                prop_assert!(text.trim_ascii_start().starts_with(name));
            } else {
                prop_assert_eq!(text.trim_ascii(), b"");
            }
        }
    }
}

#[cfg(test)]
mod properties;
