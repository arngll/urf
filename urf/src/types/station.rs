// SPDX-License-Identifier: ISC

//! A station: its addressing, and its configuration.
//!
//! [`Id`] represents a station's logical identity (callsign + SSID) as a
//! parsed, validated type.  `PartialEq` compares identity only, making it
//! safe for map keys, configuration values, and display.

use std::fmt;
use std::ops::Deref;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::types::config::{
    self, IspConfig, MailConfig, StationConfig, StorageConfig, TelemetryConfig,
};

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
/// # use urf::types::station::Callsign;
/// let call = Callsign::new("vk2dot").unwrap();
/// assert_eq!(call.as_str(), "VK2DOT");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Callsign(String);

impl TryFrom<String> for Callsign {
    type Error = Error;

    fn try_from(text: String) -> Result<Self, Error> {
        Self::new(&text)
    }
}

impl From<Callsign> for String {
    fn from(call: Callsign) -> Self {
        call.0
    }
}

impl From<Callsign> for Id {
    fn from(call: Callsign) -> Self {
        Self { call, ssid: Ssid::S0 }
    }
}

impl Callsign {
    /// Validate and construct a callsign, uppercasing the input.
    pub fn new(s: &str) -> Result<Self, Error> {
        if s.is_empty() {
            return Err(Error::Empty);
        }
        if s.len() > 6 {
            return Err(Error::TooLong(s.to_string()));
        }
        if let Some(bad) = s.chars().find(|c| !c.is_ascii_alphanumeric()) {
            return Err(Error::InvalidChar(bad));
        }
        Ok(Self(s.to_ascii_uppercase()))
    }

    /// Return the callsign as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn of(text: &str) -> Result<Self, Error> {
        Id::parse(text).map(|id| id.call)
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
        f.pad(&self.0)
    }
}

// ── Ssid ────────────────────────────────────────────────────────────

/// AX.25 SSID (Secondary Station Identifier), ranging from 0 to 15.
///
/// ```
/// # use urf::types::station::Ssid;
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
    pub(crate) fn as_u8(self) -> u8 {
        self.into()
    }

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

impl fmt::Display for Ssid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n: u8 = (*self).into();
        if n == 0 { Ok(()) } else { write!(f, "-{n}") }
    }
}

// ── Id (identity) ───────────────────────────────────────────────────

/// A station's logical identity: a validated callsign paired with an SSID.
///
/// Unlike the wire encoding, this type holds no wire-level metadata (extension
/// bit, command/response bit, H-bit).  `PartialEq` compares identity only.
///
/// ```
/// # use urf::types::station::{Id, Ssid};
/// let id = Id::parse("VK2DOT-5").unwrap();
/// assert_eq!(id.callsign(), "VK2DOT");
/// assert_eq!(id.ssid(), Ssid::S5);
/// assert_eq!(id.to_string(), "VK2DOT-5");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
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
    /// # use urf::types::station::{Id, Ssid};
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
        let (base, ssid) = match s.split_once('-') {
            Some((base, digits)) => {
                let n: u8 = digits.parse().map_err(|_| Error::InvalidSsid(digits.to_string()))?;
                (base, Ssid::from_repr(n).ok_or(Error::SsidOutOfRange(n))?)
            }
            None => (s, Ssid::default()),
        };
        Ok(Self { call: Callsign::new(base)?, ssid })
    }

    /// The base callsign (without SSID).
    pub fn callsign(&self) -> &str {
        &self.call
    }

    pub fn operator(&self) -> &Callsign {
        &self.call
    }

    /// The SSID.
    pub fn ssid(&self) -> Ssid {
        self.ssid
    }

    pub fn with_ssid(&self, ssid: Ssid) -> Self {
        Self { call: self.call.clone(), ssid }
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

impl From<Id> for String {
    fn from(id: Id) -> Self {
        id.to_string()
    }
}

impl TryFrom<String> for Id {
    type Error = Error;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text)
    }
}

// ── Tests ───────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #[test]
        fn station_serde_agrees_with_parsing(text in "[a-zA-Z0-9 -]{0,10}") {
            let decoded = serde_json::from_value::<Id>(serde_json::json!(&text)).map_err(|e| e.to_string());
            let expected = Id::parse(&text).map_err(|e| e.to_string());
            proptest::prop_assert_eq!(&decoded, &expected);
            if let Ok(station) = decoded {
                proptest::prop_assert_eq!(serde_json::to_value(&station).unwrap(), serde_json::json!(station.to_string()));
            }
        }
    }

    #[test]
    fn a_callsign_fills_the_column_it_is_written_in() {
        assert_eq!(format!("{:<10}|", Callsign::new("N7LEM").unwrap()), "N7LEM     |");
    }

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
            #![proptest_config(ProptestConfig::with_cases(1024))]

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

            #[test]
            fn any_text_is_a_station_or_is_refused(text in any::<String>()) {
                if let Ok(id) = Id::parse(&text) {
                    prop_assert_eq!(Id::parse(&id.to_string()), Ok(id));
                }
            }

        }
    }
}

// ── Station configuration ────────────────────────────────────────

/// Hierarchical station configuration.
///
/// The canonical configuration type for the noded node, parsed from KDL
/// by `crate::config`.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The station: its callsigns, texts and locator.
    pub station: StationConfig,
    pub netrom: Option<config::NetromStation>,
    pub tls: Option<config::Tls>,
    /// Where the protocol engine is (`None` = unattached).
    pub tnc: Option<config::TncConfig>,
    pub sessions: Option<config::SessionsConfig>,
    pub daemon: Option<config::DaemonConfig>,
    /// All services offered by this station.
    ///
    /// `None` means the configuration named no services; the binary
    /// decides what that means (noded applies
    /// [`ServicesConfig::station_defaults`](crate::types::config::services::ServicesConfig::station_defaults); the usrv
    /// daemon rejects configured services).
    pub services: Option<config::services::ServicesConfig>,
    /// OpenTelemetry and logging.
    pub telemetry: TelemetryConfig,
    /// Storage paths.
    pub storage: StorageConfig,
    /// ISP gateway configuration.
    pub isp: Option<IspConfig>,
}

impl Config {
    #[cfg(any(test, feature = "test-util"))]
    pub fn new(station: StationConfig) -> Self {
        Self {
            station,
            netrom: None,
            tls: None,
            tnc: None,
            sessions: None,
            daemon: None,
            services: None,
            telemetry: TelemetryConfig::default(),
            storage: StorageConfig::default(),
            isp: None,
        }
    }

    /// The BBS, when the station runs one.
    pub fn mail(&self) -> Option<&MailConfig> {
        self.services.as_ref()?.bbs.as_ref()
    }

    /// The APRS service, when the station runs one.
    pub fn aprs(&self) -> Option<&config::AprsConfig> {
        self.services.as_ref()?.aprs.as_ref()
    }

    /// The node's NET/ROM alias: the first alias its node service is
    /// advertised under, when it has one.
    pub fn node_alias(&self) -> Option<&crate::types::netrom::Alias> {
        self.services.as_ref()?.node.as_ref()?.address.iter().find_map(|a| match a {
            config::services::Address::Netrom { alias, .. } => Some(alias),
            _ => None,
        })
    }

    /// The callsign the node answers on over AX.25, which is what a call
    /// it places for a caller goes out as.
    pub fn node_ax25_callsign(&self) -> Option<&Id> {
        self.services.as_ref()?.node.as_ref()?.ax25_callsign()
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn storage_is_in_memory_only_when_it_says_so() {
        let mut storage = config::StorageConfig::default();
        assert!(!storage.in_memory());
        storage.sqlite_data_dir = ":memory:".into();
        assert!(storage.in_memory());
    }

    #[test]
    fn a_new_station_config_has_sensible_values() {
        let sc = Config::new(StationConfig::new(Id::parse("N7LEM").unwrap()));
        assert_eq!(sc.station.id.to_string(), "N7LEM");
        // A config that names no services stays honest: the binary
        // decides what "no services" means (noded applies the
        // station defaults; the daemon requires the absence).
        assert!(sc.services.is_none());
        assert!(sc.telemetry.otlp_endpoint.is_none());
        assert_eq!(sc.storage.sqlite_data_dir, std::path::Path::new("./data"));
        assert!(sc.aprs().is_none());
        assert!(sc.mail().is_none());
    }
}
