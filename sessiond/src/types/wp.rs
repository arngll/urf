// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! White Pages data types.
//!
//! The White Pages (WP) system tracks station location and routing
//! information across the packet network.  Records use dual-copy
//! semantics: User-type updates overwrite both copies, while
//! Inferred/Guessed updates only modify the secondary copy.
//! The secondary is promoted to primary after 30 days of stability.

use serde::{Deserialize, Serialize};

/// WP record type — determines authority level.
///
/// Type hierarchy: User > Inferred > Guessed.
/// Derived order matters: Guessed < Inferred < User.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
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
    pub fn as_char(&self) -> char {
        match self {
            Type::Guessed => 'G',
            Type::Inferred => 'I',
            Type::User => 'U',
        }
    }

    /// Parse from a single character.
    pub fn from_char(c: char) -> Option<Self> {
        match c.to_ascii_uppercase() {
            'G' => Some(Type::Guessed),
            'I' => Some(Type::Inferred),
            'U' => Some(Type::User),
            _ => None,
        }
    }
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_char())
    }
}

/// A White Pages record for a single callsign.
///
/// Uses dual-copy semantics: User-type updates overwrite both copies,
/// while Inferred/Guessed updates only modify the secondary copy.
/// The secondary is promoted to primary after 30 days of stability.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub callsign: String,
    pub name: String,
    pub wp_type: Type,
    /// Whether this record has changed and needs propagation.
    pub changed: bool,
    /// Number of times this callsign has been seen.
    pub seen_count: u16,
    /// Unix timestamp of last modification.
    pub last_modified: u64,
    /// Unix timestamp of last time this call was seen active.
    pub last_seen: u64,
    /// Primary home BBS (stable, promoted from secondary).
    pub first_homebbs: String,
    /// Secondary home BBS (updated by I/G, promoted after 30 days).
    pub second_homebbs: String,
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
    pub fn new(callsign: &str) -> Self {
        Self {
            callsign: callsign.to_ascii_uppercase(),
            name: String::new(),
            wp_type: Type::Guessed,
            changed: false,
            seen_count: 0,
            last_modified: 0,
            last_seen: 0,
            first_homebbs: String::new(),
            second_homebbs: String::new(),
            first_zip: String::new(),
            second_zip: String::new(),
            first_qth: String::new(),
            second_qth: String::new(),
        }
    }
}

/// Information carried in a WP update (partial — only non-None fields applied).
#[derive(Debug, Clone, Default)]
pub struct UpdateInfo {
    pub name: Option<String>,
    pub homebbs: Option<String>,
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

    // ── Record::new ──────────────────────────────────────────

    #[test]
    fn record_new_uppercases_callsign() {
        let rec = Record::new("n7lem");
        assert_eq!(rec.callsign, "N7LEM");
    }

    #[test]
    fn record_new_defaults() {
        let rec = Record::new("W1AW");
        assert_eq!(rec.wp_type, Type::Guessed);
        assert!(!rec.changed);
        assert_eq!(rec.seen_count, 0);
        assert_eq!(rec.last_modified, 0);
        assert!(rec.name.is_empty());
        assert!(rec.first_homebbs.is_empty());
        assert!(rec.second_homebbs.is_empty());
        assert!(rec.first_qth.is_empty());
        assert!(rec.second_qth.is_empty());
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
