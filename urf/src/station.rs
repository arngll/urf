// SPDX-License-Identifier: ISC

//! A station: its addressing, and its configuration.
//!
//! [`Id`] represents a station's logical identity (callsign + SSID) as a
//! parsed, validated type.  `PartialEq` compares identity only, making it
//! safe for map keys, configuration values, and display.

use std::fmt;
use std::ops::Deref;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod codec;
#[cfg(feature = "packet-api")]
pub mod wire;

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
}

// ── Callsign ────────────────────────────────────────────────────────

/// A validated AX.25 callsign: 1–6 uppercase ASCII alphanumeric characters.
///
/// ```
/// # use urf::station::Callsign;
/// let call = "vk2dot".parse::<Callsign>().unwrap();
/// assert_eq!(call.as_str(), "VK2DOT");
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Callsign([u8; 6]);

impl TryFrom<String> for Callsign {
    type Error = Error;

    fn try_from(text: String) -> Result<Self, Error> {
        text.parse()
    }
}

impl FromStr for Callsign {
    type Err = Error;

    /// Validate and construct a callsign, uppercasing the input.
    fn from_str(s: &str) -> Result<Self, Error> {
        if s.is_empty() {
            return Err(Error::Empty);
        }
        if s.len() > 6 {
            return Err(Error::TooLong(s.to_string()));
        }
        if let Some(bad) = s.chars().find(|c| !c.is_ascii_alphanumeric()) {
            return Err(Error::InvalidChar(bad));
        }
        let mut bytes = [0u8; 6];
        bytes[..s.len()].copy_from_slice(s.as_bytes());
        bytes.make_ascii_uppercase();
        Ok(Self(bytes))
    }
}

impl From<Callsign> for String {
    fn from(call: Callsign) -> Self {
        call.as_str().to_owned()
    }
}

impl From<Callsign> for Id {
    fn from(call: Callsign) -> Self {
        Self { call, ssid: Ssid::S0 }
    }
}

impl Callsign {
    pub fn from_ascii(ascii: &[u8]) -> Result<Self, Error> {
        let mut bytes = [0u8; 6];
        if ascii.is_empty() {
            return Err(Error::Empty);
        }
        if ascii.len() > bytes.len() {
            return Err(Error::TooLong(String::from_utf8_lossy(ascii).into_owned()));
        }
        for (slot, &byte) in bytes.iter_mut().zip(ascii) {
            if !byte.is_ascii_alphanumeric() {
                return Err(Error::InvalidChar(char::from(byte)));
            }
            *slot = byte.to_ascii_uppercase();
        }
        Ok(Self(bytes))
    }

    /// Return the callsign as a string slice.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(self.as_bytes()).unwrap_or_default()
    }

    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.0.iter().position(|&b| b == 0).unwrap_or(6)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0[..self.len()]
    }

    pub fn of(text: &str) -> Result<Self, Error> {
        text.parse::<Id>().map(|id| id.call)
    }
}

impl Deref for Callsign {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq<str> for Callsign {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Callsign {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl fmt::Debug for Callsign {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Callsign").field(&self.as_str()).finish()
    }
}

impl fmt::Display for Callsign {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

// ── Ssid ────────────────────────────────────────────────────────────

/// AX.25 SSID (Secondary Station Identifier), ranging from 0 to 15.
///
/// ```
/// # use urf::station::Ssid;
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
    #[must_use]
    pub fn flipped(self) -> Self {
        match self {
            Self::S0 => Self::S15,
            Self::S1 => Self::S14,
            Self::S2 => Self::S13,
            Self::S3 => Self::S12,
            Self::S4 => Self::S11,
            Self::S5 => Self::S10,
            Self::S6 => Self::S9,
            Self::S7 => Self::S8,
            Self::S8 => Self::S7,
            Self::S9 => Self::S6,
            Self::S10 => Self::S5,
            Self::S11 => Self::S4,
            Self::S12 => Self::S3,
            Self::S13 => Self::S2,
            Self::S14 => Self::S1,
            Self::S15 => Self::S0,
        }
    }
}

impl TryFrom<u8> for Ssid {
    type Error = Error;

    fn try_from(n: u8) -> Result<Self, Error> {
        Self::from_repr(n).ok_or(Error::SsidOutOfRange(n))
    }
}

impl fmt::Display for Ssid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n: u8 = (*self).into();
        if n == 0 { Ok(()) } else { write!(f, "-{n}") }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SsidRange {
    lowest: Ssid,
    highest: Ssid,
}

impl SsidRange {
    pub fn new(lowest: Ssid, highest: Ssid) -> Option<Self> {
        (lowest <= highest).then_some(Self { lowest, highest })
    }

    pub fn lowest(self) -> Ssid {
        self.lowest
    }

    pub fn highest(self) -> Ssid {
        self.highest
    }

    pub fn contains(self, ssid: Ssid) -> bool {
        (self.lowest..=self.highest).contains(&ssid)
    }
}

impl From<Ssid> for SsidRange {
    fn from(only: Ssid) -> Self {
        Self { lowest: only, highest: only }
    }
}

// ── Id (identity) ───────────────────────────────────────────────────

/// A station's logical identity: a validated callsign paired with an SSID.
///
/// Unlike the wire encoding, this type holds no wire-level metadata (extension
/// bit, command/response bit, H-bit).  `PartialEq` compares identity only.
///
/// ```
/// # use urf::station::{Id, Ssid};
/// let id = "VK2DOT-5".parse::<Id>().unwrap();
/// assert_eq!(id.callsign(), "VK2DOT");
/// assert_eq!(id.ssid(), Ssid::S5);
/// assert_eq!(id.to_string(), "VK2DOT-5");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id {
    call: Callsign,
    ssid: Ssid,
}

impl Id {
    pub const QST: Self = Self { call: Callsign(*b"QST\0\0\0"), ssid: Ssid::S0 };

    pub fn new(call: Callsign, ssid: Ssid) -> Self {
        Self { call, ssid }
    }

    /// The base callsign (without SSID).
    pub fn callsign(&self) -> Callsign {
        self.call
    }

    pub fn operator(&self) -> &Callsign {
        &self.call
    }

    /// The SSID.
    pub fn ssid(&self) -> Ssid {
        self.ssid
    }

    #[must_use]
    pub fn with_ssid(&self, ssid: Ssid) -> Self {
        Self { call: self.call, ssid }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pattern {
    pub callsign: Callsign,
    pub ssid: Option<Ssid>,
}

impl Pattern {
    pub fn matches(&self, id: &Id) -> bool {
        self.callsign == id.call && self.ssid.is_none_or(|ssid| ssid == id.ssid)
    }

    pub fn id(&self) -> Option<Id> {
        self.ssid.map(|ssid| Id::new(self.callsign, ssid))
    }
}

impl From<Id> for Pattern {
    fn from(id: Id) -> Self {
        Self { callsign: id.call, ssid: Some(id.ssid) }
    }
}

impl fmt::Display for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.ssid {
            Some(ssid) => Id::new(self.callsign, ssid).fmt(f),
            None => write!(f, "{}-*", self.callsign),
        }
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = format!("{}{}", self.call, self.ssid);
        f.pad(&s)
    }
}

impl FromStr for Id {
    type Err = Error;

    /// Parse a text representation like `"VK2DOT-5"`.
    fn from_str(s: &str) -> Result<Self, Error> {
        if s.is_empty() {
            return Err(Error::Empty);
        }
        let (base, ssid) = match s.split_once('-') {
            Some((base, digits)) => {
                let n: u8 = digits.parse().map_err(|_| Error::InvalidSsid(digits.to_string()))?;
                (base, Ssid::from_repr(n).ok_or(Error::SsidOutOfRange(n))?)
            }
            None => (s, Ssid::default()),
        };
        Ok(Self { call: base.parse::<Callsign>()?, ssid })
    }
}

impl From<Id> for String {
    fn from(id: Id) -> Self {
        id.to_string()
    }
}

impl TryFrom<String> for Id {
    type Error = Error;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

// ── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qst_is_the_station_qst_with_no_ssid() {
        assert_eq!(Id::QST, "QST".parse::<Id>().unwrap());
        assert_eq!(Id::QST.to_string(), "QST");
    }

    proptest::proptest! {
        #[test]
        fn station_serde_agrees_with_parsing(text in "[a-zA-Z0-9 -]{0,10}") {
            let decoded = serde_json::from_value::<Id>(serde_json::json!(&text)).map_err(|e| e.to_string());
            let expected = text.parse::<Id>().map_err(|e| e.to_string());
            proptest::prop_assert_eq!(&decoded, &expected);
            if let Ok(station) = decoded {
                proptest::prop_assert_eq!(serde_json::to_value(station).unwrap(), serde_json::json!(station.to_string()));
            }
        }
    }

    #[test]
    fn a_callsign_fills_the_column_it_is_written_in() {
        assert_eq!(format!("{:<10}|", "N7LEM".parse::<Callsign>().unwrap()), "N7LEM     |");
    }

    // ── Callsign tests ──────────────────────────────────────────

    #[test]
    fn callsign_valid() {
        let c = "vk2dot".parse::<Callsign>().unwrap();
        assert_eq!(c.as_str(), "VK2DOT");
    }

    #[test]
    fn callsign_short() {
        let c = "W1".parse::<Callsign>().unwrap();
        assert_eq!(c.as_str(), "W1");
    }

    #[test]
    fn callsign_reject_empty() {
        assert!(matches!("".parse::<Callsign>(), Err(Error::Empty)));
    }

    #[test]
    fn callsign_reject_too_long() {
        assert!(matches!("VK2DOTX".parse::<Callsign>(), Err(Error::TooLong(_))));
    }

    #[test]
    fn callsign_reject_invalid_char() {
        assert!(matches!("VK2.OT".parse::<Callsign>(), Err(Error::InvalidChar('.'))));
    }

    #[test]
    fn callsign_display() {
        let c = "n7lem".parse::<Callsign>().unwrap();
        assert_eq!(c.to_string(), "N7LEM");
    }

    #[test]
    fn callsign_deref() {
        let c = "VK2DOT".parse::<Callsign>().unwrap();
        let s: &str = &c;
        assert_eq!(s, "VK2DOT");
    }

    #[test]
    fn callsign_ord() {
        let a = "A1B".parse::<Callsign>().unwrap();
        let b = "Z9X".parse::<Callsign>().unwrap();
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
        let id = "VK2DOT".parse::<Id>().unwrap();
        assert_eq!(id.callsign(), "VK2DOT");
        assert_eq!(id.ssid(), Ssid::S0);
        assert_eq!(id.to_string(), "VK2DOT");
    }

    #[test]
    fn id_parse_with_ssid() {
        let id = "VK2DOT-5".parse::<Id>().unwrap();
        assert_eq!(id.callsign(), "VK2DOT");
        assert_eq!(id.ssid(), Ssid::S5);
        assert_eq!(id.to_string(), "VK2DOT-5");
    }

    #[test]
    fn id_parse_ssid_15() {
        let id = "N0CALL-15".parse::<Id>().unwrap();
        assert_eq!(id.ssid(), Ssid::S15);
    }

    #[test]
    fn id_parse_ssid_0_omitted() {
        let id = "N0CALL-0".parse::<Id>().unwrap();
        assert_eq!(id.ssid(), Ssid::S0);
        assert_eq!(id.to_string(), "N0CALL");
    }

    #[test]
    fn id_parse_lowercase() {
        let id = "vk2dot-5".parse::<Id>().unwrap();
        assert_eq!(id.to_string(), "VK2DOT-5");
    }

    #[test]
    fn id_reject_empty() {
        assert!(matches!("".parse::<Id>(), Err(Error::Empty)));
    }

    #[test]
    fn id_reject_too_long() {
        assert!(matches!("VK2DOTX-1".parse::<Id>(), Err(Error::TooLong(_))));
    }

    #[test]
    fn id_reject_ssid_out_of_range() {
        assert!(matches!("VK2DOT-16".parse::<Id>(), Err(Error::SsidOutOfRange(16))));
    }

    #[test]
    fn id_reject_invalid_char() {
        assert!(matches!("VK2.OT".parse::<Id>(), Err(Error::InvalidChar('.'))));
    }

    #[test]
    fn id_eq_is_identity_only() {
        let a = "VK2DOT-5".parse::<Id>().unwrap();
        let b = "VK2DOT-5".parse::<Id>().unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn id_ne_on_ssid() {
        let a = "VK2DOT-5".parse::<Id>().unwrap();
        let b = "VK2DOT-6".parse::<Id>().unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn id_ne_on_callsign() {
        let a = "VK2DOT-5".parse::<Id>().unwrap();
        let b = "W1AW-5".parse::<Id>().unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn id_from_str() {
        let id: Id = "VK2DOT-5".parse().unwrap();
        assert_eq!(id.to_string(), "VK2DOT-5");
    }

    #[test]
    fn id_new_with_ssid() {
        let id = Id::new("VK2DOT".parse::<Callsign>().unwrap(), Ssid::S5);
        assert_eq!(id.to_string(), "VK2DOT-5");
    }

    #[test]
    fn id_serde_roundtrip() {
        let id = "VK2DOT-5".parse::<Id>().unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"VK2DOT-5\"");
        let back: Id = serde_json::from_str(&json).unwrap();
        assert_eq!(id, back);
    }

    #[test]
    fn a_callsign_serializes_and_debugs_as_its_text() {
        let call = "vk2dot".parse::<Callsign>().unwrap();
        assert_eq!(serde_json::to_string(&call).unwrap(), "\"VK2DOT\"");
        assert_eq!(format!("{call:?}"), "Callsign(\"VK2DOT\")");
    }

    #[test]
    fn a_callsign_equals_its_text_and_no_other() {
        let call = "vk2dot".parse::<Callsign>().unwrap();
        assert!(call == *"VK2DOT");
        assert!(call != *"W1AW");
        assert!(call == "VK2DOT");
        assert!(call != "W1AW");
    }

    #[test]
    fn an_ssid_is_zero_to_fifteen() {
        assert_eq!(Ssid::try_from(5), Ok(Ssid::S5));
        assert_eq!(Ssid::try_from(16), Err(Error::SsidOutOfRange(16)));
    }

    #[test]
    fn a_flipped_ssid_counts_down_from_fifteen() {
        assert_eq!(Ssid::S5.flipped(), Ssid::S10);
        assert_eq!(Ssid::S15.flipped(), Ssid::S0);
    }

    #[test]
    fn every_byte_from_0_to_15_and_no_other_is_an_ssid() {
        for n in 0..=u8::MAX {
            match Ssid::try_from(n) {
                Ok(ssid) => {
                    assert!(n <= 15, "{n}");
                    assert_eq!(Ssid::from_repr(n), Some(ssid));
                    assert_eq!(u8::from(ssid), n);
                    assert_eq!(u8::from(ssid.flipped()), 15 - n);
                    assert_eq!(ssid.flipped().flipped(), ssid);
                }
                Err(error) => {
                    assert!(n > 15, "{n}");
                    assert_eq!(Ssid::from_repr(n), None);
                    assert_eq!(error, Error::SsidOutOfRange(n));
                }
            }
        }
    }

    #[test]
    fn a_range_has_its_lowest_ssid_first() {
        assert_eq!(SsidRange::new(Ssid::S5, Ssid::S4), None);
        let one = SsidRange::new(Ssid::S5, Ssid::S5).expect("a range of one");
        assert_eq!(one.lowest(), Ssid::S5);
        assert_eq!(one.highest(), Ssid::S5);
    }

    #[test]
    fn a_range_of_one_ssid_begins_and_ends_with_it() {
        assert_eq!(Some(SsidRange::from(Ssid::S5)), SsidRange::new(Ssid::S5, Ssid::S5));
    }

    #[test]
    fn id_serde_no_ssid() {
        let id = "W1AW".parse::<Id>().unwrap();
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
                .prop_map(|(call, ssid)| Id::new(call.parse::<Callsign>().unwrap(), ssid))
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn callsign_roundtrip(s in callsign_strategy()) {
                let cs = s.parse::<Callsign>().unwrap();
                prop_assert_eq!(cs.as_str(), &s);
            }

            #[test]
            fn id_parse_display_roundtrip(id in id_strategy()) {
                let s = id.to_string();
                let parsed = s.parse::<Id>().unwrap();
                prop_assert_eq!(parsed, id);
            }

            #[test]
            fn any_text_is_a_station_or_is_refused(text in any::<String>()) {
                if let Ok(id) = text.parse::<Id>() {
                    prop_assert_eq!(id.to_string().parse::<Id>(), Ok(id));
                }
            }

        }
    }

    #[test]
    fn an_ssid_flips_to_fifteen_less_it() {
        for (n, flipped) in (0..=15u8).zip((0..=15u8).rev()) {
            assert_eq!(u8::from(Ssid::try_from(n).unwrap().flipped()), flipped);
        }
    }

    #[test]
    fn a_callsign_is_a_station_at_ssid_zero_and_takes_another() {
        let call = Callsign::try_from("n7lem".to_string()).unwrap();
        let id = Id::from(call);
        assert_eq!(id.to_string(), "N7LEM");
        assert_eq!(id.operator(), &call);
        assert_eq!(id.with_ssid(Ssid::S5).to_string(), "N7LEM-5");
    }
}

#[cfg(test)]
mod callsign_tests;

#[cfg(any(test, feature = "test-util"))]
pub mod testing;
