// SPDX-License-Identifier: ISC

use std::fmt;
use std::str::FromStr;

use bstr::BString;

const SEEN: &str = "seen";
const NEW: &str = "new";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(String);

impl Name {
    pub fn seen() -> Self {
        Self(SEEN.to_owned())
    }

    pub fn parse(text: impl AsRef<[u8]>) -> Result<Self, NotAName> {
        let text = text.as_ref();
        let malformed = || NotAName::Malformed(text.into());
        let name = std::str::from_utf8(text).map_err(|_| malformed())?;
        let starts_with_a_letter = name.starts_with(|c: char| c.is_ascii_alphabetic());
        if !starts_with_a_letter || !name.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(malformed());
        }
        let name = name.to_ascii_lowercase();
        if name == NEW {
            return Err(NotAName::New);
        }
        Ok(Self(name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotAName {
    #[error("a sequence's name is a letter followed by letters and digits, not {0:?}")]
    Malformed(BString),
    #[error("new is every message not in seen, and cannot name a sequence")]
    New,
}

impl FromStr for Name {
    type Err = NotAName;

    fn from_str(text: &str) -> Result<Self, NotAName> {
        Self::parse(text)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_name_is_a_letter_and_then_letters_and_digits_in_either_case() {
        for (text, name) in [
            ("todo", "todo"),
            ("Todo", "todo"),
            ("a1", "a1"),
            ("x", "x"),
            ("cur", "cur"),
            ("all", "all"),
            ("unseen", "unseen"),
        ] {
            assert_eq!(text.parse::<Name>().unwrap().as_str(), name);
        }
        assert_eq!("SEEN".parse::<Name>().unwrap(), Name::seen());
        assert_eq!(Name::seen().to_string(), "seen");
    }

    #[test]
    fn what_is_not_a_name_is_refused_with_the_reason() {
        for (text, why) in [
            ("1a", "a sequence's name is a letter followed by letters and digits, not \"1a\""),
            (
                "to-do",
                "a sequence's name is a letter followed by letters and digits, not \"to-do\"",
            ),
            ("été", "a sequence's name is a letter followed by letters and digits, not \"été\""),
            ("", "a sequence's name is a letter followed by letters and digits, not \"\""),
            ("new", "new is every message not in seen, and cannot name a sequence"),
            ("New", "new is every message not in seen, and cannot name a sequence"),
        ] {
            assert_eq!(text.parse::<Name>().unwrap_err().to_string(), why);
        }
        assert_eq!(
            Name::parse(b"\xE8").unwrap_err().to_string(),
            "a sequence's name is a letter followed by letters and digits, not \"\\xe8\""
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_name_reads_back_as_it_is_written(text in "[A-Za-z][A-Za-z0-9]{0,11}") {
            prop_assume!(!text.eq_ignore_ascii_case("new"));
            let name: Name = text.parse().unwrap();
            prop_assert_eq!(name.as_str(), text.to_ascii_lowercase());
            prop_assert_eq!(name.to_string().parse(), Ok(name));
        }

        #[test]
        fn any_text_is_a_name_or_is_refused(
            text in any::<String>(),
            octets in prop::collection::vec(any::<u8>(), 0..12),
        ) {
            let _ = text.parse::<Name>();
            let _ = Name::parse(&octets);
        }
    }
}
