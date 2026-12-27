// SPDX-License-Identifier: ISC

use bstr::{BStr, BString};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use crate::octets;

#[derive(Clone, PartialEq, Eq, Default)]
pub struct Subject(BString);

impl fmt::Debug for Subject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl Subject {
    pub fn as_bstr(&self) -> &BStr {
        self
    }
}

impl std::ops::Deref for Subject {
    type Target = BStr;

    fn deref(&self) -> &BStr {
        self.0.as_ref()
    }
}

impl<T: AsRef<[u8]>> From<T> for Subject {
    fn from(text: T) -> Self {
        Self(octets::one_line(text))
    }
}

impl Serialize for Subject {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&octets::lossy(self))
    }
}

impl<'de> Deserialize<'de> for Subject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn each_control_character_in_a_subject_is_a_space() {
        assert_eq!(Subject::from("x\r/EX\rK 1").as_bstr(), "x /EX K 1");
        assert_eq!(Subject::from("Hi\r\nthere").as_bstr(), "Hi  there");
        assert_eq!(Subject::from("a\tb\0c\u{1b}\u{7f}").as_bstr(), "a b c  ");
    }

    #[test]
    fn a_subject_is_otherwise_the_octets_it_was_made_of() {
        assert_eq!(Subject::from("  Grüße, 73 ").as_bstr(), "  Grüße, 73 ");
        assert_eq!(Subject::from(b"Tr\xE8s bien").as_bstr(), b"Tr\xE8s bien");
        assert_eq!(Subject::from("").as_bstr(), "");
    }

    #[test]
    fn a_subject_read_from_json_has_no_control_character() {
        let subject: Subject = serde_json::from_str(r#""x\r/EX\rK 1""#).unwrap();
        assert_eq!(subject.as_bstr(), "x /EX K 1");
        assert_eq!(serde_json::to_string(&subject).unwrap(), r#""x /EX K 1""#);
    }

    #[test]
    fn an_octet_that_is_not_utf8_is_u_fffd_in_json() {
        let subject = Subject::from(b"Tr\xE8s bien");
        assert_eq!(serde_json::to_string(&subject).unwrap(), "\"Tr\u{fffd}s bien\"");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn no_subject_has_a_control_character(text in prop::collection::vec(any::<u8>(), 0..40)) {
            prop_assert!(!Subject::from(text).iter().any(u8::is_ascii_control));
        }

        #[test]
        fn text_without_a_control_character_is_the_subject_unchanged(
            text in prop::collection::vec(prop_oneof![0x20u8..0x7f, 0x80u8..], 0..40),
        ) {
            let subject = Subject::from(&text);
            prop_assert_eq!(subject.as_bstr(), text);
        }
    }
}
