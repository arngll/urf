// SPDX-License-Identifier: ISC

use bstr::{BStr, BString};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use crate::octets;

#[derive(Clone, PartialEq, Eq)]
pub struct Name(BString);

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl Name {
    pub fn as_bstr(&self) -> &BStr {
        self
    }
}

impl std::ops::Deref for Name {
    type Target = BStr;

    fn deref(&self) -> &BStr {
        self.0.as_ref()
    }
}

impl<T: AsRef<[u8]>> From<T> for Name {
    fn from(text: T) -> Self {
        Self(octets::one_line(text))
    }
}

impl Serialize for Name {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&octets::lossy(self))
    }
}

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn each_control_character_in_a_name_is_a_space() {
        assert_eq!(Name::from("a.txt\r\nFile: 9 b").as_bstr(), "a.txt  File: 9 b");
        assert_eq!(Name::from("a\tb\0c\u{1b}\u{7f}").as_bstr(), "a b c  ");
    }

    #[test]
    fn a_name_is_otherwise_the_octets_it_was_made_of() {
        assert_eq!(Name::from(" Straße 1.gif").as_bstr(), " Straße 1.gif");
        assert_eq!(Name::from(b"Stra\xE1e.txt").as_bstr(), b"Stra\xE1e.txt");
        assert_eq!(Name::from("").as_bstr(), "");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn no_name_has_a_control_character(text in prop::collection::vec(any::<u8>(), 0..40)) {
            prop_assert!(!Name::from(text).iter().any(u8::is_ascii_control));
        }

        #[test]
        fn text_without_a_control_character_is_the_name_unchanged(
            text in prop::collection::vec(prop_oneof![0x20u8..0x7f, 0x80u8..], 0..40),
        ) {
            let name = Name::from(&text);
            prop_assert_eq!(name.as_bstr(), text);
        }
    }
}
