// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//!
//! Two principal types model station addressing:
//!
//! - [`Id`] represents a station's logical identity (callsign + SSID) as a
//!   parsed, validated type.  `PartialEq` compares identity only, making it
//!   safe for map keys, configuration values, and display.
//!   address, including protocol-level metadata bits (extension, command/
//!   response, has-been-repeated).  Use it for protocol frame processing.
//!
//! encoding frames.

use std::fmt;
use std::ops::Deref;

use thiserror::Error;

// ── Error ───────────────────────────────────────────────────────────

/// Errors from station identifier parsing and wire-format conversion.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum Error {
    #[error("callsign is empty")]
    Empty,
    #[error("callsign base too long (max 6 characters): {0}")]
    TooLong(String),
    #[error("invalid character in callsign: {0}")]
    InvalidChar(char),
    #[error("SSID out of range (0-15): {0}")]
    SsidOutOfRange(u8),
    #[error("invalid SSID format: {0}")]
    InvalidSsid(String),
    #[error("invalid wire ID length: expected 7, got {0}")]
    InvalidLength(usize),
    #[error("wire ID is all zeros")]
    AllZeros,
}

// ── Callsign ────────────────────────────────────────────────────────

/// A validated AX.25 callsign: 1–6 uppercase ASCII alphanumeric characters.
///
/// ```
/// # use usrv::types::station::Callsign;
/// let call = Callsign::new("vk2dot").unwrap();
/// assert_eq!(call.as_str(), "VK2DOT");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Callsign(String);

impl Callsign {
    /// Validate and construct a callsign, uppercasing the input.
    pub fn new(s: &str) -> Result<Self, Error> {
        if s.is_empty() {
            return Err(Error::Empty);
        }
        if s.len() > 6 {
            return Err(Error::TooLong(s.to_string()));
        }
        for ch in s.chars() {
            if !ch.is_ascii_alphanumeric() {
                return Err(Error::InvalidChar(ch));
            }
        }
        Ok(Self(s.to_ascii_uppercase()))
    }

    /// Return the callsign as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Deref for Callsign {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Callsign {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// ── Ssid ────────────────────────────────────────────────────────────

/// AX.25 SSID (Secondary Station Identifier), ranging from 0 to 15.
///
/// ```
/// # use usrv::types::station::Ssid;
/// let ssid = Ssid::from_repr(5).unwrap();
/// assert_eq!(u8::from(ssid), 5);
/// assert_eq!(ssid.to_string(), "-5");
/// assert_eq!(Ssid::default().to_string(), "");
/// ```
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    strum::FromRepr,
    num_enum::IntoPrimitive,
    Default,
)]
#[repr(u8)]
pub enum Ssid {
    #[default]
    S0 = 0,
    S1 = 1,
    S2 = 2,
    S3 = 3,
    S4 = 4,
    S5 = 5,
    S6 = 6,
    S7 = 7,
    S8 = 8,
    S9 = 9,
    S10 = 10,
    S11 = 11,
    S12 = 12,
    S13 = 13,
    S14 = 14,
    S15 = 15,
}

impl Ssid {
    /// Return the numeric value of this SSID.
    pub fn as_u8(self) -> u8 {
        self.into()
    }
}

impl fmt::Display for Ssid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n: u8 = (*self).into();
        if n == 0 { Ok(()) } else { write!(f, "-{n}") }
    }
}

// ── Id (identity) ───────────────────────────────────────────────────

/// A station's logical identity: a validated callsign paired with an SSID.
///
/// Unlike the wire encoding, this type carries no wire-level metadata (extension
/// bit, command/response bit, H-bit).  `PartialEq` compares identity only.
///
/// ```
/// # use usrv::types::station::{Id, Ssid};
/// let id = Id::parse("VK2DOT-5").unwrap();
/// assert_eq!(id.callsign(), "VK2DOT");
/// assert_eq!(id.ssid(), Ssid::S5);
/// assert_eq!(id.to_string(), "VK2DOT-5");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Id {
    call: Callsign,
    ssid: Ssid,
}

impl Id {
    /// Construct from a callsign string and SSID.
    ///
    /// # Examples
    ///
    /// ```
    /// # use usrv::types::station::{Id, Ssid};
    /// let id = Id::new("VK2DOT", Ssid::S5).unwrap();
    /// assert_eq!(id.callsign(), "VK2DOT");
    /// assert_eq!(id.ssid(), Ssid::S5);
    /// ```
    pub fn new(call: &str, ssid: Ssid) -> Result<Self, Error> {
        Ok(Self { call: Callsign::new(call)?, ssid })
    }

    /// Parse a text representation like `"VK2DOT-5"`.
    pub fn parse(s: &str) -> Result<Self, Error> {
        if s.is_empty() {
            return Err(Error::Empty);
        }
        let (base, ssid_val) = if let Some(pos) = s.find('-') {
            let base = &s[..pos];
            let ssid_str = &s[pos + 1..];
            let n: u8 = ssid_str.parse().map_err(|_| Error::InvalidSsid(ssid_str.to_string()))?;
            if n > 15 {
                return Err(Error::SsidOutOfRange(n));
            }
            (base, n)
        } else {
            (s, 0u8)
        };
        let call = Callsign::new(base)?;
        let ssid = Ssid::from_repr(ssid_val).unwrap_or_default();
        Ok(Self { call, ssid })
    }

    /// The base callsign (without SSID).
    pub fn callsign(&self) -> &str {
        &self.call
    }

    /// The SSID.
    pub fn ssid(&self) -> Ssid {
        self.ssid
    }
}

/// Extension trait for `Option<Id>` to simplify display formatting.
pub trait OptionalId {
    /// Returns the display string of the contained `Id`, or an empty string if `None`.
    fn display(&self) -> String;
}

impl OptionalId for Option<Id> {
    fn display(&self) -> String {
        match self {
            Some(id) => id.to_string(),
            None => String::new(),
        }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = format!("{}{}", self.call, self.ssid);
        f.pad(&s)
    }
}

impl TryFrom<&str> for Id {
    type Error = Error;
    fn try_from(s: &str) -> Result<Self, Self::Error> {
        Self::parse(s)
    }
}

impl serde::Serialize for Id {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> serde::Deserialize<'de> for Id {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

// ── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── Callsign tests ──────────────────────────────────────────

    #[test]
    fn callsign_valid() {
        let c = Callsign::new("vk2dot").unwrap();
        assert_eq!(c.as_str(), "VK2DOT");
    }

    #[test]
    fn callsign_short() {
        let c = Callsign::new("W1").unwrap();
        assert_eq!(c.as_str(), "W1");
    }

    #[test]
    fn callsign_reject_empty() {
        assert!(matches!(Callsign::new(""), Err(Error::Empty)));
    }

    #[test]
    fn callsign_reject_too_long() {
        assert!(matches!(Callsign::new("VK2DOTX"), Err(Error::TooLong(_))));
    }

    #[test]
    fn callsign_reject_invalid_char() {
        assert!(matches!(Callsign::new("VK2.OT"), Err(Error::InvalidChar('.'))));
    }

    #[test]
    fn callsign_display() {
        let c = Callsign::new("n7lem").unwrap();
        assert_eq!(c.to_string(), "N7LEM");
    }

    #[test]
    fn callsign_deref() {
        let c = Callsign::new("VK2DOT").unwrap();
        let s: &str = &c;
        assert_eq!(s, "VK2DOT");
    }

    #[test]
    fn callsign_ord() {
        let a = Callsign::new("A1B").unwrap();
        let b = Callsign::new("Z9X").unwrap();
        assert!(a < b);
    }

    // ── Ssid tests ──────────────────────────────────────────────

    #[test]
    fn ssid_from_repr() {
        assert_eq!(Ssid::from_repr(0), Some(Ssid::S0));
        assert_eq!(Ssid::from_repr(15), Some(Ssid::S15));
        assert_eq!(Ssid::from_repr(16), None);
    }

    #[test]
    fn ssid_into_u8() {
        assert_eq!(u8::from(Ssid::S5), 5);
        assert_eq!(u8::from(Ssid::S0), 0);
    }

    #[test]
    fn ssid_display_zero() {
        assert_eq!(Ssid::S0.to_string(), "");
    }

    #[test]
    fn ssid_display_nonzero() {
        assert_eq!(Ssid::S5.to_string(), "-5");
        assert_eq!(Ssid::S15.to_string(), "-15");
    }

    #[test]
    fn ssid_default() {
        assert_eq!(Ssid::default(), Ssid::S0);
    }

    // ── Id tests ────────────────────────────────────────────────

    #[test]
    fn id_parse_simple() {
        let id = Id::parse("VK2DOT").unwrap();
        assert_eq!(id.callsign(), "VK2DOT");
        assert_eq!(id.ssid(), Ssid::S0);
        assert_eq!(id.to_string(), "VK2DOT");
    }

    #[test]
    fn id_parse_with_ssid() {
        let id = Id::parse("VK2DOT-5").unwrap();
        assert_eq!(id.callsign(), "VK2DOT");
        assert_eq!(id.ssid(), Ssid::S5);
        assert_eq!(id.to_string(), "VK2DOT-5");
    }

    #[test]
    fn id_parse_ssid_15() {
        let id = Id::parse("N0CALL-15").unwrap();
        assert_eq!(id.ssid(), Ssid::S15);
    }

    #[test]
    fn id_parse_ssid_0_omitted() {
        let id = Id::parse("N0CALL-0").unwrap();
        assert_eq!(id.ssid(), Ssid::S0);
        assert_eq!(id.to_string(), "N0CALL");
    }

    #[test]
    fn id_parse_lowercase() {
        let id = Id::parse("vk2dot-5").unwrap();
        assert_eq!(id.to_string(), "VK2DOT-5");
    }

    #[test]
    fn id_reject_empty() {
        assert!(matches!(Id::parse(""), Err(Error::Empty)));
    }

    #[test]
    fn id_reject_too_long() {
        assert!(matches!(Id::parse("VK2DOTX-1"), Err(Error::TooLong(_))));
    }

    #[test]
    fn id_reject_ssid_out_of_range() {
        assert!(matches!(Id::parse("VK2DOT-16"), Err(Error::SsidOutOfRange(16))));
    }

    #[test]
    fn id_reject_invalid_char() {
        assert!(matches!(Id::parse("VK2.OT"), Err(Error::InvalidChar('.'))));
    }

    #[test]
    fn id_eq_is_identity_only() {
        let a = Id::parse("VK2DOT-5").unwrap();
        let b = Id::parse("VK2DOT-5").unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn id_ne_on_ssid() {
        let a = Id::parse("VK2DOT-5").unwrap();
        let b = Id::parse("VK2DOT-6").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn id_ne_on_callsign() {
        let a = Id::parse("VK2DOT-5").unwrap();
        let b = Id::parse("W1AW-5").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn id_try_from_str() {
        let id: Id = "VK2DOT-5".try_into().unwrap();
        assert_eq!(id.to_string(), "VK2DOT-5");
    }

    #[test]
    fn id_new_with_ssid() {
        let id = Id::new("VK2DOT", Ssid::S5).unwrap();
        assert_eq!(id.to_string(), "VK2DOT-5");
    }

    #[test]
    fn id_serde_roundtrip() {
        let id = Id::parse("VK2DOT-5").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"VK2DOT-5\"");
        let back: Id = serde_json::from_str(&json).unwrap();
        assert_eq!(id, back);
    }

    #[test]
    fn id_serde_no_ssid() {
        let id = Id::parse("W1AW").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"W1AW\"");
    }

    mod proptests {
        use super::*;
        use proptest::prelude::*;

        /// Strategy for valid callsign strings (1-6 uppercase alphanumeric).
        fn callsign_strategy() -> impl Strategy<Value = String> {
            prop::collection::vec(
                prop::sample::select(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".as_slice().to_vec()),
                1..=6,
            )
            .prop_map(|chars| chars.into_iter().map(|b| b as char).collect())
        }

        /// Strategy for valid Ssid values (0-15).
        fn ssid_strategy() -> impl Strategy<Value = Ssid> {
            (0u8..=15).prop_map(|n| Ssid::from_repr(n).unwrap())
        }

        /// Strategy for valid station::Id values.
        fn id_strategy() -> impl Strategy<Value = Id> {
            (callsign_strategy(), ssid_strategy())
                .prop_map(|(call, ssid)| Id::new(&call, ssid).unwrap())
        }

        proptest! {
            #[test]
            fn callsign_roundtrip(s in callsign_strategy()) {
                let cs = Callsign::new(&s).unwrap();
                prop_assert_eq!(cs.as_str(), &s);
            }

            #[test]
            fn id_parse_display_roundtrip(id in id_strategy()) {
                let s = id.to_string();
                let parsed = Id::parse(&s).unwrap();
                prop_assert_eq!(parsed, id);
            }

        }
    }
}
