// SPDX-License-Identifier: ISC

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub struct Name(String);

impl Name {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Name {
    fn from(text: &str) -> Self {
        Self(crate::one_line(text))
    }
}

impl From<String> for Name {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<Name> for String {
    fn from(name: Name) -> Self {
        name.0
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
    fn each_control_character_in_a_name_is_a_space() {
        assert_eq!(Name::from("a.txt\r\nFile: 9 b").as_str(), "a.txt  File: 9 b");
        assert_eq!(Name::from("a\tb\0c\u{1b}\u{7f}\u{85}").as_str(), "a b c   ");
    }

    #[test]
    fn a_name_is_otherwise_the_text_it_was_made_of() {
        assert_eq!(Name::from(" Straße 1.gif").as_str(), " Straße 1.gif");
        assert_eq!(Name::from("").as_str(), "");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn no_name_has_a_control_character(text in r"[\x00-\x20a-z\x7f-\xa0]{0,40}") {
            prop_assert!(!Name::from(text).as_str().contains(char::is_control));
        }

        #[test]
        fn text_without_a_control_character_is_the_name_unchanged(text in r"\PC{0,40}") {
            let name = Name::from(text.as_str());
            prop_assert_eq!(name.as_str(), text);
        }
    }
}
