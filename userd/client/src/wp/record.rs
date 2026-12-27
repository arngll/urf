// SPDX-License-Identifier: ISC

//! White Pages data types.
//!
//! The White Pages (WP) system tracks station location and routing
//! information across the packet network.  Records use dual-copy
//! semantics: User-type updates overwrite both copies, while
//! Inferred/Guessed updates only modify the secondary copy.
//! The secondary is promoted to primary after 30 days of stability.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use urf_mail::{message, octets};

use urf::station;

/// WP record type — determines authority level.
///
/// Type hierarchy: User > Inferred > Guessed.
/// Derived order matters: Guessed < Inferred < User.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, strum::IntoStaticStr,
)]
pub enum Type {
    /// Guessed from context (lowest authority).
    Guessed,
    /// Inferred from R: lines in message headers.
    Inferred,
    /// User-supplied (highest authority, overwrites both copies).
    User,
}

impl Type {
    /// Single-character representation for protocol use.
    pub fn as_char(self) -> char {
        match self {
            Self::Guessed => 'G',
            Self::Inferred => 'I',
            Self::User => 'U',
        }
    }

    /// Parse from a single character.
    pub fn from_char(c: char) -> Option<Self> {
        match c.to_ascii_uppercase() {
            'G' => Some(Self::Guessed),
            'I' => Some(Self::Inferred),
            'U' => Some(Self::User),
            _ => None,
        }
    }
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_char())
    }
}

const RESERVED: &[&str] = &[
    "AMPR", "CMS", "FILE", "GATEWAY", "MCAST", "RELAY", "RMS", "SERVER", "SMTP", "SWITCH", "SYNC",
    "SYSOP", "SYSTEM", "WINLINK",
];

pub fn callsign(text: impl AsRef<[u8]>) -> Option<station::Callsign> {
    let call = *octets::parse::<station::Id>(text.as_ref())?.operator();
    let a_station = call.len() >= 3
        && call.chars().any(|ch| ch.is_ascii_alphabetic())
        && call.chars().any(|ch| ch.is_ascii_digit())
        && !RESERVED.contains(&call.as_str());
    a_station.then_some(call)
}

/// A White Pages record for a single callsign.
///
/// Uses dual-copy semantics: User-type updates overwrite both copies,
/// while Inferred/Guessed updates only modify the secondary copy.
/// The secondary is promoted to primary after 30 days of stability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub callsign: station::Callsign,
    pub name: String,
    pub wp_type: Type,
    /// Whether this record has changed and needs propagation.
    pub changed: bool,
    /// Number of times this callsign has been seen.
    pub seen_count: u16,
    /// Last modification.
    pub last_modified: Option<Timestamp>,
    /// Last time this call was seen active.
    pub last_seen: Option<Timestamp>,
    /// Primary home BBS (stable, promoted from secondary).
    #[serde(with = "message::blank_or")]
    pub first_homebbs: Option<message::At>,
    /// Secondary home BBS (updated by I/G, promoted after 30 days).
    #[serde(with = "message::blank_or")]
    pub second_homebbs: Option<message::At>,
    /// Primary ZIP code.
    pub first_zip: String,
    /// Secondary ZIP code.
    pub second_zip: String,
    /// Primary QTH (location).
    pub first_qth: String,
    /// Secondary QTH.
    pub second_qth: String,
}

impl Record {
    /// Create a new empty record for a callsign.
    pub fn new(callsign: station::Callsign) -> Self {
        Self {
            callsign,
            name: String::new(),
            wp_type: Type::Guessed,
            changed: false,
            seen_count: 0,
            last_modified: None,
            last_seen: None,
            first_homebbs: None,
            second_homebbs: None,
            first_zip: String::new(),
            second_zip: String::new(),
            first_qth: String::new(),
            second_qth: String::new(),
        }
    }

    pub fn homebbs(&self) -> Option<&message::At> {
        self.first_homebbs.as_ref().or(self.second_homebbs.as_ref())
    }
}

/// Information in a WP update (partial — only non-None fields applied).
#[derive(Debug, Clone, Default)]
pub struct UpdateInfo {
    pub name: Option<String>,
    pub homebbs: Option<message::At>,
    pub qth: Option<String>,
    pub zip: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Type ordering ────────────────────────────────────────

    #[test]
    fn type_ordering_guessed_lowest() {
        assert!(Type::Guessed < Type::Inferred);
        assert!(Type::Guessed < Type::User);
    }

    #[test]
    fn type_ordering_inferred_middle() {
        assert!(Type::Inferred > Type::Guessed);
        assert!(Type::Inferred < Type::User);
    }

    #[test]
    fn type_ordering_user_highest() {
        assert!(Type::User > Type::Guessed);
        assert!(Type::User > Type::Inferred);
    }

    // ── as_char / from_char ──────────────────────────────────

    #[test]
    fn as_char_values() {
        assert_eq!(Type::Guessed.as_char(), 'G');
        assert_eq!(Type::Inferred.as_char(), 'I');
        assert_eq!(Type::User.as_char(), 'U');
    }

    #[test]
    fn from_char_uppercase() {
        assert_eq!(Type::from_char('G'), Some(Type::Guessed));
        assert_eq!(Type::from_char('I'), Some(Type::Inferred));
        assert_eq!(Type::from_char('U'), Some(Type::User));
    }

    #[test]
    fn from_char_lowercase() {
        assert_eq!(Type::from_char('g'), Some(Type::Guessed));
        assert_eq!(Type::from_char('i'), Some(Type::Inferred));
        assert_eq!(Type::from_char('u'), Some(Type::User));
    }

    #[test]
    fn from_char_invalid() {
        assert_eq!(Type::from_char('X'), None);
        assert_eq!(Type::from_char('0'), None);
    }

    #[test]
    fn as_char_from_char_roundtrip() {
        for ty in [Type::Guessed, Type::Inferred, Type::User] {
            assert_eq!(Type::from_char(ty.as_char()), Some(ty));
        }
    }

    // ── Display ──────────────────────────────────────────────

    #[test]
    fn display_matches_as_char() {
        assert_eq!(format!("{}", Type::Guessed), "G");
        assert_eq!(format!("{}", Type::Inferred), "I");
        assert_eq!(format!("{}", Type::User), "U");
    }

    #[test]
    fn a_callsign_the_white_pages_keep_is_the_station_without_its_ssid() {
        assert_eq!(callsign("n7lem").unwrap().as_str(), "N7LEM");
        assert_eq!(callsign("VK2DOT-5").unwrap().as_str(), "VK2DOT");
        for call in ["A1B", "AB1C", "W1AW"] {
            assert!(callsign(call).is_some(), "{call}");
        }
    }

    #[test]
    fn a_callsign_needs_a_letter_a_digit_and_three_to_six_characters() {
        for call in ["AB", "VK2DOTX", "ABCDE", "12345", "N7:EM", "N7 EM"] {
            assert_eq!(callsign(call), None, "{call}");
        }
    }

    #[test]
    fn a_service_name_a_network_reserves_is_never_a_callsign() {
        for call in ["RMS", "rms", "SYSOP", "WINLINK", "SMTP"] {
            assert_eq!(callsign(call), None, "{call}");
        }
    }

    // ── Record::new ──────────────────────────────────────────

    #[test]
    fn record_new_defaults() {
        let rec = Record::new(callsign("W1AW").unwrap());
        assert_eq!(rec.callsign.as_str(), "W1AW");
        assert_eq!(rec.wp_type, Type::Guessed);
        assert!(!rec.changed);
        assert_eq!(rec.seen_count, 0);
        assert_eq!((rec.last_modified, rec.last_seen), (None, None));
        assert!(rec.name.is_empty());
        assert!(rec.first_homebbs.is_none());
        assert!(rec.second_homebbs.is_none());
        assert!(rec.first_qth.is_empty());
        assert!(rec.second_qth.is_empty());
    }

    #[test]
    fn resolve_homebbs_prefers_first() {
        let mut rec = Record::new(callsign("N7LEM").unwrap());
        rec.first_homebbs = message::At::new("HOME1");
        rec.second_homebbs = message::At::new("HOME2");
        assert_eq!(rec.homebbs(), message::At::new("HOME1").as_ref());
    }

    #[test]
    fn resolve_homebbs_falls_back_to_second() {
        let mut rec = Record::new(callsign("N7LEM").unwrap());
        rec.second_homebbs = message::At::new("BACKUP");
        assert_eq!(rec.homebbs(), message::At::new("BACKUP").as_ref());
    }

    #[test]
    fn resolve_homebbs_none_if_empty() {
        let rec = Record::new(callsign("N7LEM").unwrap());
        assert_eq!(rec.homebbs(), None);
    }

    // ── UpdateInfo ───────────────────────────────────────────

    #[test]
    fn update_info_default_all_none() {
        let info = UpdateInfo::default();
        assert!(info.name.is_none());
        assert!(info.homebbs.is_none());
        assert!(info.qth.is_none());
        assert!(info.zip.is_none());
    }
}
