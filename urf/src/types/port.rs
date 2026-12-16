// SPDX-License-Identifier: ISC

//! Validated port numbers.
//!
//! Defines [`Num`], a validated port number in the range 1..=65535.
//! In the session server a port number identifies a packetd
//! channel for display and configuration; packetd itself owns
//! port semantics.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::NonZeroU16;
use std::str::FromStr;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Name(Arc<str>);

const NAME_CHARS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("a port name is empty")]
    Empty,
    #[error("a port name is longer than {NAME_CHARS} characters: {0}")]
    TooLong(String),
    #[error("a port name has a character outside A-Z, a-z, 0-9, - and _: {0:?}")]
    BadChar(char),
}

impl Name {
    pub fn parse(text: &str) -> Result<Self, NameError> {
        if let Some(bad) =
            text.chars().find(|c| !(c.is_ascii_alphanumeric() || *c == '-' || *c == '_'))
        {
            return Err(NameError::BadChar(bad));
        }
        match text.len() {
            0 => Err(NameError::Empty),
            1..=NAME_CHARS => Ok(Self(Arc::from(text))),
            _ => Err(NameError::TooLong(text.to_owned())),
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub fn shared(&self) -> Arc<str> {
        Arc::clone(&self.0)
    }

    pub fn numbered(num: Num) -> Self {
        Self(Arc::from(format!("port-{num}")))
    }

    pub fn local() -> Self {
        Self(Arc::from(LOCAL_NAME))
    }

    pub fn is_local(&self) -> bool {
        self == LOCAL_NAME
    }
}

impl PartialEq<str> for Name {
    fn eq(&self, other: &str) -> bool {
        &*self.0 == other
    }
}

impl PartialEq<&str> for Name {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

impl TryFrom<&str> for Name {
    type Error = NameError;

    fn try_from(text: &str) -> Result<Self, NameError> {
        Self::parse(text)
    }
}

impl TryFrom<String> for Name {
    type Error = NameError;

    fn try_from(text: String) -> Result<Self, NameError> {
        Self::parse(&text)
    }
}

impl From<Name> for String {
    fn from(name: Name) -> Self {
        name.0.to_string()
    }
}

impl std::ops::Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl std::borrow::Borrow<str> for Name {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// A validated port number in the range 1..=65535.
///
/// Port numbers identify physical or virtual radio ports in the node.
/// Zero is not a valid port number, and packetd numbers ports up to 65535
/// ports.
///
/// # Examples
///
/// ```
/// use urf::types::port;
///
/// let p = port::Num::new(1).unwrap();
/// assert_eq!(p.get(), 1);
///
/// assert!(port::Num::new(0).is_none());
/// assert_eq!(port::Num::new(65535).map(port::Num::get), Some(65535));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Num(NonZeroU16);

impl Num {
    /// Creates a port number from a raw `u16`, returning `None` if the
    /// value is zero.
    ///
    /// ```
    /// use urf::types::port;
    ///
    /// assert!(port::Num::new(1).is_some());
    /// assert!(port::Num::new(65535).is_some());
    /// assert!(port::Num::new(0).is_none());
    /// ```
    pub const fn new(n: u16) -> Option<Self> {
        match NonZeroU16::new(n) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    /// Returns the port number as a `u16`.
    pub const fn get(self) -> u16 {
        self.0.get()
    }
}

/// The loopback: where a call to an address this station answers at is
/// served, rather than being put on the air.
///
/// A port number like any other, so a session that arrived this way
/// says where it came from and a listener can name it in the ports it
/// answers on.  It has no `Mac`: there is no modem, no channel and
/// nothing to transmit on, and the switch's accessors know it by name
/// instead.
pub const LOCAL: Num = Num(NonZeroU16::MAX);

/// What the loopback is called, in `PORTS` and wherever a port is
/// named.
pub const LOCAL_NAME: &str = "LOCAL";

/// The highest number a configured port may take.
///
/// One below [`LOCAL`], so the loopback's number is reserved by
/// construction: a configuration cannot produce it, and nothing has to
/// check that it did not.
pub const HIGHEST: u16 = u16::MAX - 1;

impl fmt::Display for Num {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for Num {
    type Err = NumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let n: u32 = s.parse().map_err(|_| NumError::Parse(s.to_owned()))?;
        Self::try_from(n)
    }
}

impl TryFrom<u8> for Num {
    type Error = NumError;

    fn try_from(n: u8) -> Result<Self, Self::Error> {
        Self::try_from(u16::from(n))
    }
}

impl TryFrom<u16> for Num {
    type Error = NumError;

    fn try_from(n: u16) -> Result<Self, Self::Error> {
        Self::new(n).ok_or_else(|| NumError::Range(u32::from(n)))
    }
}

impl TryFrom<u32> for Num {
    type Error = NumError;

    fn try_from(n: u32) -> Result<Self, Self::Error> {
        match u16::try_from(n) {
            Ok(n) => Self::try_from(n),
            Err(_) => Err(NumError::Range(n)),
        }
    }
}

impl From<Num> for u16 {
    fn from(n: Num) -> Self {
        n.get()
    }
}

impl From<Num> for u32 {
    fn from(n: Num) -> Self {
        Self::from(n.get())
    }
}

impl From<Num> for usize {
    fn from(n: Num) -> Self {
        Self::from(n.get())
    }
}

/// Error type for invalid port numbers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NumError {
    /// The numeric value is outside the range 1..=65535.
    #[error("port number {0} out of range 1..=65535")]
    Range(u32),
    /// The input string could not be parsed as a number.
    #[error("invalid port number: {0:?}")]
    Parse(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #[test]
        fn serde_agrees_with_port_number_conversion(
            n in proptest::prop_oneof![proptest::strategy::Just(0u16), proptest::prelude::any::<u16>()]
        ) {
            let decoded = serde_json::from_value::<Num>(serde_json::json!(n)).map_err(|e| e.to_string());
            let expected = Num::try_from(n).map_err(|e| e.to_string());
            proptest::prop_assert_eq!(&decoded, &expected);
            if let Ok(port) = decoded {
                proptest::prop_assert_eq!(serde_json::to_value(port).unwrap(), serde_json::json!(n));
            }
        }
    }

    #[test]
    fn every_u16_is_a_port_exactly_when_it_is_not_zero() {
        for n in 0..=u16::MAX {
            assert_eq!(Num::new(n), Num::try_from(n).ok(), "{n}");
            match Num::try_from(n) {
                Ok(port) => {
                    assert_ne!(n, 0);
                    assert_eq!(
                        (port.get(), u16::from(port), u32::from(port), usize::from(port)),
                        (n, n, u32::from(n), usize::from(n))
                    );
                }
                Err(error) => assert_eq!((n, error), (0, NumError::Range(0))),
            }
        }
    }

    #[test]
    fn every_u8_is_the_port_its_u16_is() {
        for n in 0..=u8::MAX {
            assert_eq!(Num::try_from(n), Num::try_from(u16::from(n)), "{n}");
        }
    }

    #[test]
    fn a_u32_is_a_port_from_1_to_65535_and_out_of_range_at_either_side() {
        for (n, expected) in [
            (0, Err(NumError::Range(0))),
            (1, Ok(1)),
            (65535, Ok(65535)),
            (65536, Err(NumError::Range(65536))),
            (u32::MAX, Err(NumError::Range(u32::MAX))),
        ] {
            assert_eq!(Num::try_from(n).map(u32::from), expected, "{n}");
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1024))]

        #[test]
        fn a_u32_is_a_port_exactly_when_it_is_from_1_to_65535(
            n in proptest::prop_oneof![0..=70_000u32, proptest::prelude::any::<u32>()]
        ) {
            let expected = if (1..=65535).contains(&n) { Ok(n) } else { Err(NumError::Range(n)) };
            proptest::prop_assert_eq!(Num::try_from(n).map(u32::from), expected);
        }
    }

    #[test]
    fn new_valid_range() {
        for n in 1..=65535u16 {
            let p = Num::new(n).unwrap();
            assert_eq!(p.get(), n);
        }
    }

    #[test]
    fn a_port_name_is_shared_by_reference_count() {
        let name = Name::parse("vhf").unwrap();
        assert_eq!(name.shared(), std::sync::Arc::from("vhf"));
        assert_eq!(name, "vhf");
    }

    #[test]
    fn a_port_known_only_by_its_number_is_named_for_it() {
        assert_eq!(Name::numbered(Num::new(7).unwrap()).to_string(), "port-7");
        assert_eq!(Name::numbered(LOCAL).to_string(), "port-65535");
    }

    #[test]
    fn the_loopback_is_the_top_number_and_is_called_local() {
        assert_eq!((LOCAL.get(), HIGHEST), (65535, 65534));
        assert_eq!(Name::local(), LOCAL_NAME);
        assert!(Name::local().is_local());
        assert!(!Name::parse("vhf").unwrap().is_local());
        assert_eq!(Name::local().to_string(), "LOCAL");
    }

    #[test]
    fn port_names_join_as_their_text() {
        assert_eq!([Name::parse("vhf").unwrap(), Name::parse("hf").unwrap()].join(", "), "vhf, hf");
    }

    #[test]
    fn new_zero_is_none() {
        assert!(Num::new(0).is_none());
    }

    #[test]
    fn a_port_number_is_any_of_1_to_65535() {
        assert_eq!(Num::try_from(129u16).map(u16::from), Ok(129));
        assert_eq!(Num::try_from(65535u16).map(u16::from), Ok(65535));
        assert_eq!(Num::try_from(0u16), Err(NumError::Range(0)));
        assert_eq!(Num::try_from(65536u32), Err(NumError::Range(65536)));
        assert_eq!("300".parse::<Num>().map(u16::from), Ok(300));
        assert_eq!(NumError::Range(65536).to_string(), "port number 65536 out of range 1..=65535");
    }

    #[test]
    fn display() {
        let p = Num::new(42).unwrap();
        assert_eq!(p.to_string(), "42");
    }

    #[test]
    fn ordering() {
        let a = Num::new(1).unwrap();
        let b = Num::new(128).unwrap();
        assert!(a < b);
    }

    #[test]
    fn try_from_u8_valid() {
        let p = Num::try_from(5u8).unwrap();
        assert_eq!(p.get(), 5);
    }

    #[test]
    fn try_from_u8_zero() {
        assert_eq!(Num::try_from(0u8), Err(NumError::Range(0)));
    }

    #[test]
    fn try_from_u16_valid() {
        let p = Num::try_from(100u16).unwrap();
        assert_eq!(p.get(), 100);
    }

    #[test]
    fn try_from_u32_valid() {
        let p = Num::try_from(1u32).unwrap();
        assert_eq!(p.get(), 1);
    }

    #[test]
    fn try_from_u32_too_large() {
        assert_eq!(Num::try_from(70000u32), Err(NumError::Range(70000)));
    }

    #[test]
    fn from_num_to_primitives() {
        let p = Num::new(42).unwrap();
        assert_eq!(u16::from(p), 42);
        assert_eq!(u16::from(p), 42);
        assert_eq!(u32::from(p), 42);
        assert_eq!(usize::from(p), 42);
    }

    #[test]
    fn from_str_valid() {
        let p: Num = "7".parse().unwrap();
        assert_eq!(p.get(), 7);
    }

    #[test]
    fn from_str_zero() {
        assert_eq!("0".parse::<Num>(), Err(NumError::Range(0)));
    }

    #[test]
    fn from_str_too_large() {
        assert_eq!("70000".parse::<Num>(), Err(NumError::Range(70000)));
    }

    #[test]
    fn from_str_not_a_number() {
        assert_eq!("abc".parse::<Num>(), Err(NumError::Parse("abc".into())));
    }

    #[test]
    fn from_str_negative() {
        assert_eq!("-1".parse::<Num>(), Err(NumError::Parse("-1".into())));
    }

    #[test]
    fn serde_roundtrip() {
        let p = Num::new(99).unwrap();
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(json, "99");
        let back: Num = serde_json::from_str(&json).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn serde_deserialize_zero_fails() {
        assert_eq!(
            serde_json::from_str::<Num>("0").map_err(|e| e.to_string()),
            Err("port number 0 out of range 1..=65535".into())
        );
    }

    #[test]
    fn serde_deserialize_too_large_fails() {
        assert!(serde_json::from_str::<Num>("70000").is_err());
    }

    #[test]
    fn error_display() {
        let e = NumError::Range(0);
        assert_eq!(e.to_string(), "port number 0 out of range 1..=65535");

        let e = NumError::Parse("abc".into());
        assert_eq!(e.to_string(), "invalid port number: \"abc\"");
    }

    #[test]
    fn copy_semantics() {
        let a = Num::new(1).unwrap();
        let b = a;
        assert_eq!(a, b);
    }

    #[test]
    fn hash_consistency() {
        use std::collections::HashSet;
        let mut set = HashSet::new();
        let p = Num::new(10).unwrap();
        set.insert(p);
        assert!(set.contains(&p));
    }
}

#[cfg(test)]
mod name_tests {
    use proptest::prelude::*;

    use super::{Name, NameError};

    #[test]
    fn a_port_name_is_one_to_32_letters_digits_hyphens_and_underscores() {
        for good in ["vhf", "2m", "VHF_1", "port-2", "a", "A234567890123456789012345678901_"] {
            assert_eq!(Name::parse(good).map(|name| name.to_string()), Ok(good.to_owned()));
        }
        assert_eq!(Name::parse(""), Err(NameError::Empty));
        assert_eq!(
            Name::parse("A2345678901234567890123456789012x"),
            Err(NameError::TooLong("A2345678901234567890123456789012x".to_owned()))
        );
        assert_eq!(Name::parse("vhf$"), Err(NameError::BadChar('$')));
        assert_eq!(Name::parse("v hf"), Err(NameError::BadChar(' ')));
        assert_eq!(Name::parse("vhf.1"), Err(NameError::BadChar('.')));
        assert_eq!(Name::parse("v\u{e9}hf"), Err(NameError::BadChar('\u{e9}')));
    }

    #[test]
    fn a_port_name_keeps_its_case() {
        assert_ne!(Name::parse("vhf"), Name::parse("VHF"));
        assert_eq!(Name::parse("Vhf").map(|name| name.to_string()), Ok("Vhf".to_owned()));
    }

    #[test]
    fn a_refusal_says_what_was_wrong() {
        assert_eq!(NameError::Empty.to_string(), "a port name is empty");
        assert_eq!(
            Name::parse("vhf$").unwrap_err().to_string(),
            "a port name has a character outside A-Z, a-z, 0-9, - and _: '$'"
        );
        assert_eq!(
            Name::parse(&"x".repeat(33)).unwrap_err().to_string(),
            format!("a port name is longer than 32 characters: {}", "x".repeat(33))
        );
    }

    #[test]
    fn a_port_name_is_read_from_text_and_from_configuration() {
        assert_eq!(Name::try_from("vhf"), Name::parse("vhf"));
        assert_eq!(Name::try_from("vhf".to_owned()), Name::parse("vhf"));
        assert_eq!(
            serde_json::from_value::<Name>(serde_json::json!("vhf")).ok(),
            Name::parse("vhf").ok()
        );
        assert!(serde_json::from_value::<Name>(serde_json::json!("v hf")).is_err());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_port_name_parses_back(text in "[A-Za-z0-9_-]{1,32}") {
            let name = Name::parse(&text).unwrap();
            prop_assert_eq!(name.to_string(), text);
            prop_assert_eq!(Name::parse(&name.to_string()), Ok(name));
        }

        #[test]
        fn any_text_is_a_port_name_or_is_refused(text in any::<String>()) {
            if let Ok(name) = Name::parse(&text) {
                prop_assert_eq!(name.to_string(), text);
            }
        }
    }
}
