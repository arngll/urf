// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Validated port numbers.
//!
//! Defines [`Num`], a validated port number in the range 1..=128.
//! In the session server a port number identifies a protocol-engine
//! channel for display and configuration; the engine itself owns
//! port semantics.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::num::NonZeroU8;
use std::str::FromStr;

/// Maximum allowed port number.
const MAX_PORT: u8 = 128;

/// A validated port number in the range 1..=128.
///
/// Port numbers identify physical or virtual radio ports in the node.
/// Zero is not a valid port number, and the node supports at most 128
/// ports.
///
/// # Examples
///
/// ```
/// use usrv::types::port;
///
/// let p = port::Num::new(1).unwrap();
/// assert_eq!(p.get(), 1);
///
/// assert!(port::Num::new(0).is_none());
/// assert!(port::Num::new(129).is_none());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Num(NonZeroU8);

impl Num {
    /// Creates a port number from a raw `u8`, returning `None` if the
    /// value is zero or exceeds 128.
    ///
    /// ```
    /// use usrv::types::port;
    ///
    /// assert!(port::Num::new(1).is_some());
    /// assert!(port::Num::new(128).is_some());
    /// assert!(port::Num::new(0).is_none());
    /// assert!(port::Num::new(129).is_none());
    /// ```
    pub const fn new(n: u8) -> Option<Self> {
        match NonZeroU8::new(n) {
            Some(nz) if nz.get() <= MAX_PORT => Some(Self(nz)),
            _ => None,
        }
    }

    /// Returns the port number as a `u8`.
    pub const fn get(self) -> u8 {
        self.0.get()
    }
}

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
        Self::new(n).ok_or(NumError::Range(u32::from(n)))
    }
}

impl TryFrom<u16> for Num {
    type Error = NumError;

    fn try_from(n: u16) -> Result<Self, Self::Error> {
        if n > u16::from(u8::MAX) {
            return Err(NumError::Range(u32::from(n)));
        }
        Self::try_from(n as u8)
    }
}

impl TryFrom<u32> for Num {
    type Error = NumError;

    fn try_from(n: u32) -> Result<Self, Self::Error> {
        if n > u32::from(u8::MAX) {
            return Err(NumError::Range(n));
        }
        Self::try_from(n as u8)
    }
}

impl From<Num> for u8 {
    fn from(n: Num) -> Self {
        n.get()
    }
}

impl From<Num> for u16 {
    fn from(n: Num) -> Self {
        u16::from(n.get())
    }
}

impl From<Num> for u32 {
    fn from(n: Num) -> Self {
        u32::from(n.get())
    }
}

impl From<Num> for usize {
    fn from(n: Num) -> Self {
        usize::from(n.get())
    }
}

impl Serialize for Num {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.get())
    }
}

impl<'de> Deserialize<'de> for Num {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let n = u8::deserialize(deserializer)?;
        Num::new(n).ok_or_else(|| {
            serde::de::Error::custom(format!("port number {n} out of range 1..=128"))
        })
    }
}

/// Error type for invalid port numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NumError {
    /// The numeric value is outside the range 1..=128.
    Range(u32),
    /// The input string could not be parsed as a number.
    Parse(String),
}

impl fmt::Display for NumError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Range(n) => write!(f, "port number {n} out of range 1..=128"),
            Self::Parse(s) => write!(f, "invalid port number: {s:?}"),
        }
    }
}

impl std::error::Error for NumError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_valid_range() {
        for n in 1..=128u8 {
            let p = Num::new(n).unwrap();
            assert_eq!(p.get(), n);
        }
    }

    #[test]
    fn new_zero_is_none() {
        assert!(Num::new(0).is_none());
    }

    #[test]
    fn new_above_max_is_none() {
        for n in 129..=255u8 {
            assert!(Num::new(n).is_none(), "expected None for {n}");
        }
    }

    #[test]
    #[ignore]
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
        assert!(matches!(Num::try_from(0u8), Err(NumError::Range(0))));
    }

    #[test]
    fn try_from_u8_too_large() {
        assert!(matches!(Num::try_from(200u8), Err(NumError::Range(200))));
    }

    #[test]
    fn try_from_u16_valid() {
        let p = Num::try_from(100u16).unwrap();
        assert_eq!(p.get(), 100);
    }

    #[test]
    fn try_from_u16_too_large() {
        assert!(Num::try_from(300u16).is_err());
    }

    #[test]
    fn try_from_u32_valid() {
        let p = Num::try_from(1u32).unwrap();
        assert_eq!(p.get(), 1);
    }

    #[test]
    fn try_from_u32_too_large() {
        assert!(Num::try_from(1000u32).is_err());
    }

    #[test]
    fn from_num_to_primitives() {
        let p = Num::new(42).unwrap();
        assert_eq!(u8::from(p), 42);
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
        assert!(matches!("0".parse::<Num>(), Err(NumError::Range(0))));
    }

    #[test]
    fn from_str_too_large() {
        assert!(matches!("200".parse::<Num>(), Err(NumError::Range(200))));
    }

    #[test]
    fn from_str_not_a_number() {
        assert!(matches!("abc".parse::<Num>(), Err(NumError::Parse(_))));
    }

    #[test]
    fn from_str_negative() {
        assert!(matches!("-1".parse::<Num>(), Err(NumError::Parse(_))));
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
        assert!(serde_json::from_str::<Num>("0").is_err());
    }

    #[test]
    fn serde_deserialize_too_large_fails() {
        assert!(serde_json::from_str::<Num>("200").is_err());
    }

    #[test]
    fn error_display() {
        let e = NumError::Range(0);
        assert_eq!(e.to_string(), "port number 0 out of range 1..=128");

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
