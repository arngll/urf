// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! User profile types.
//!
//! Defines the [`Profile`] and [`Flags`] types used to represent
//! a BBS user account.  These are pure data types: password hashing
//! and verification live in `ubpq_apps::auth`.

use bitflags::bitflags;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::types::message;

bitflags! {
    /// User permission and status flags.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Flags: u32 {
        /// F_Excluded = 0x0001
        const EXCLUDED      = 0x0001;
        /// F_Expert = 0x0004
        const EXPERT        = 0x0004;
        /// F_SYSOP = 0x0008
        const SYSOP         = 0x0008;
        /// F_BBS = 0x0010
        const BBS           = 0x0010;
        /// F_RMSREDIRECT = 0x0020 (RMS redirect, NOT PMS)
        const RMS_REDIRECT  = 0x0020;
        /// F_DDD = 0x0100 (reserved)
        const DDD           = 0x0100;
        /// F_EEE = 0x0200 (reserved)
        const EEE           = 0x0200;
        /// F_PMS = 0x0800
        const PMS           = 0x0800;
        /// F_EMAIL = 0x1000
        const EMAIL         = 0x1000;
        /// F_HOLDMAIL = 0x2000
        const HOLD_MAIL     = 0x2000;
        /// F_POLLRMS = 0x4000
        const RMS_POLL      = 0x4000;
        /// F_SYSOP_IN_LM = 0x8000
        const SYSOP_IN_LM  = 0x8000;
        /// F_Temp_B2_BBS = 0x00010000 ("Winlink Express User")
        const TEMP_B2_BBS   = 0x0001_0000;
        /// F_APRSMFOR = 0x00100000
        const APRS_MFOR     = 0x0010_0000;
    }
}

impl Flags {
    /// Parse a flag from a user-facing name (case-insensitive, substring match).
    ///
    /// Accepts abbreviations like "EXC" for Excluded, "EXP" for Expert, etc.
    /// Returns the single-bit `Flags` value, or `None` if unrecognized.
    pub fn parse_name(s: &str) -> Option<Self> {
        let upper = s.to_ascii_uppercase();
        if upper.contains("EXC") {
            Some(Self::EXCLUDED)
        } else if upper.contains("EXP") {
            Some(Self::EXPERT)
        } else if upper.contains("SYS") {
            Some(Self::SYSOP)
        } else if upper.contains("BBS") {
            Some(Self::BBS)
        } else if upper.contains("PMS") {
            Some(Self::PMS)
        } else if upper.contains("EMAIL") {
            Some(Self::EMAIL)
        } else if upper.contains("HOLD") {
            Some(Self::HOLD_MAIL)
        } else if upper.contains("RMS") {
            Some(Self::RMS_POLL)
        } else if upper.contains("APRS") {
            Some(Self::APRS_MFOR)
        } else {
            None
        }
    }

    /// Display name for this flag (for a single-bit value).
    pub fn display_name(&self) -> &'static str {
        match *self {
            Self::EXCLUDED => "EXC",
            Self::EXPERT => "EXP",
            Self::SYSOP => "SYSOP",
            Self::BBS => "BBS",
            Self::PMS => "PMS",
            Self::EMAIL => "EMAIL",
            Self::HOLD_MAIL => "HOLD",
            Self::RMS_POLL => "RMS",
            Self::APRS_MFOR => "APRS",
            _ => "?",
        }
    }
}

/// A user profile stored in the profile database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    /// Station ID (always uppercase).
    pub call: String,
    /// User's real name.
    pub name: String,
    /// Home BBS hierarchical address (e.g. "VK2RZA.NSW.AUS.OC").
    pub homebbs: String,
    /// Location (QTH).
    pub qth: String,
    /// ZIP/postal code.
    pub zip: String,
    /// Argon2 PHC-format password hash (empty = no password set).
    pub password_hash: String,
    /// User flags.
    pub flags: Flags,
    /// Lines per page for output (0 = no paging).
    pub page_len: u16,
    /// Message ID watermark — last message listed.
    pub last_listed: u32,
    /// Last login time.
    pub last_connected: Timestamp,
    /// Account creation time.
    pub created: Timestamp,
    /// RMS Express SSID bitmask (bit N = poll SSID N, 0..15).
    #[serde(default)]
    pub rms_ssid_bits: u16,
    /// Messages received counts indexed by message type ordinal (P=0, B=1, T=2, All=3).
    #[serde(default)]
    pub msgs_received: [u32; 4],
    /// Messages sent counts indexed by message type ordinal.
    #[serde(default)]
    pub msgs_sent: [u32; 4],
    /// Messages rejected inbound counts.
    #[serde(default)]
    pub msgs_rejected_in: [u32; 4],
    /// Messages rejected outbound counts.
    #[serde(default)]
    pub msgs_rejected_out: [u32; 4],
    /// Bytes forwarded inbound.
    #[serde(default)]
    pub bytes_forwarded_in: u64,
    /// Bytes forwarded outbound.
    #[serde(default)]
    pub bytes_forwarded_out: u64,
    /// Inbound connection count.
    #[serde(default)]
    pub connects_in: u32,
    /// Outbound connection count.
    #[serde(default)]
    pub connects_out: u32,
}

impl Profile {
    /// Create a new profile with defaults.
    pub fn new(call: &str, now: Timestamp) -> Self {
        Self {
            call: call.to_ascii_uppercase(),
            name: String::new(),
            homebbs: String::new(),
            qth: String::new(),
            zip: String::new(),
            password_hash: String::new(),
            flags: Flags::empty(),
            page_len: 20,
            last_listed: 0,
            last_connected: now,
            created: now,
            rms_ssid_bits: 0,
            msgs_received: [0; 4],
            msgs_sent: [0; 4],
            msgs_rejected_in: [0; 4],
            msgs_rejected_out: [0; 4],
            bytes_forwarded_in: 0,
            bytes_forwarded_out: 0,
            connects_in: 0,
            connects_out: 0,
        }
    }

    /// Increment a message statistic counter.
    pub fn increment_stat(&mut self, counter: &str, msg_type: message::Type) {
        let idx = match msg_type {
            message::Type::Personal => 0,
            message::Type::Bulletin => 1,
            message::Type::Traffic => 2,
        };
        match counter {
            "received" => {
                self.msgs_received[idx] = self.msgs_received[idx].saturating_add(1);
                self.msgs_received[3] = self.msgs_received[3].saturating_add(1);
            }
            "sent" => {
                self.msgs_sent[idx] = self.msgs_sent[idx].saturating_add(1);
                self.msgs_sent[3] = self.msgs_sent[3].saturating_add(1);
            }
            "rejected_in" => {
                self.msgs_rejected_in[idx] = self.msgs_rejected_in[idx].saturating_add(1);
                self.msgs_rejected_in[3] = self.msgs_rejected_in[3].saturating_add(1);
            }
            "rejected_out" => {
                self.msgs_rejected_out[idx] = self.msgs_rejected_out[idx].saturating_add(1);
                self.msgs_rejected_out[3] = self.msgs_rejected_out[3].saturating_add(1);
            }
            _ => {}
        }
    }

    /// Whether this user has sysop privileges.
    pub fn is_sysop(&self) -> bool {
        self.flags.contains(Flags::SYSOP)
    }

    /// Whether this user is excluded.
    pub fn is_excluded(&self) -> bool {
        self.flags.contains(Flags::EXCLUDED)
    }

    /// Whether this user is a BBS.
    pub fn is_bbs(&self) -> bool {
        self.flags.contains(Flags::BBS)
    }

    /// Whether RMS polling is enabled.
    pub fn is_rms_poll(&self) -> bool {
        self.flags.contains(Flags::RMS_POLL)
    }

    /// Set a `Flags` bit.
    pub fn set_flag(&mut self, flag: Flags) {
        self.flags |= flag;
    }

    /// Clear a `Flags` bit.
    pub fn clear_flag(&mut self, flag: Flags) {
        self.flags.remove(flag);
    }

    /// Display a human-readable flags summary.
    pub fn flags_display(&self) -> String {
        let mut parts = Vec::new();
        if self.flags.contains(Flags::EXCLUDED) {
            parts.push("EXC");
        }
        if self.flags.contains(Flags::EXPERT) {
            parts.push("EXP");
        }
        if self.flags.contains(Flags::SYSOP) {
            parts.push("SYSOP");
        }
        if self.flags.contains(Flags::BBS) {
            parts.push("BBS");
        }
        if self.flags.contains(Flags::PMS) {
            parts.push("PMS");
        }
        if self.flags.contains(Flags::EMAIL) {
            parts.push("EMAIL");
        }
        if self.flags.contains(Flags::HOLD_MAIL) {
            parts.push("HOLD");
        }
        if self.flags.contains(Flags::RMS_POLL) {
            parts.push("RMS");
        }
        if self.flags.contains(Flags::APRS_MFOR) {
            parts.push("APRS");
        }
        if parts.is_empty() { "(none)".to_string() } else { parts.join(" ") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).expect("valid timestamp")
    }

    #[test]
    fn new_defaults() {
        let now = ts(1000);
        let p = Profile::new("n7lem", now);
        assert_eq!(p.call, "N7LEM");
        assert_eq!(p.page_len, 20);
        assert_eq!(p.last_listed, 0);
        assert_eq!(p.created, now);
        assert_eq!(p.last_connected, now);
        assert!(p.name.is_empty());
        assert!(p.homebbs.is_empty());
        assert!(p.password_hash.is_empty());
        assert_eq!(p.flags, Flags::empty());
    }

    #[test]
    fn case_normalization() {
        let p = Profile::new("vk2dot", Timestamp::UNIX_EPOCH);
        assert_eq!(p.call, "VK2DOT");
    }

    #[test]
    fn flag_operations() {
        let mut p = Profile::new("N7LEM", Timestamp::UNIX_EPOCH);
        assert!(!p.is_sysop());
        assert!(!p.is_excluded());
        assert!(!p.is_bbs());

        p.flags |= Flags::SYSOP;
        assert!(p.is_sysop());

        p.flags |= Flags::EXCLUDED;
        assert!(p.is_excluded());

        p.flags |= Flags::BBS;
        assert!(p.is_bbs());
    }

    #[test]
    fn sysop_check() {
        let mut p = Profile::new("N7LEM", Timestamp::UNIX_EPOCH);
        p.flags = Flags::SYSOP | Flags::EXPERT;
        assert!(p.is_sysop());
        assert!(!p.is_excluded());
    }

    #[test]
    fn set_clear_flag() {
        let mut p = Profile::new("N7LEM", Timestamp::UNIX_EPOCH);
        p.set_flag(Flags::SYSOP);
        assert!(p.is_sysop());
        p.clear_flag(Flags::SYSOP);
        assert!(!p.is_sysop());
    }

    #[test]
    fn flags_display_empty() {
        let p = Profile::new("N7LEM", Timestamp::UNIX_EPOCH);
        assert_eq!(p.flags_display(), "(none)");
    }

    #[test]
    fn flags_display_multiple() {
        let mut p = Profile::new("N7LEM", Timestamp::UNIX_EPOCH);
        p.flags = Flags::SYSOP | Flags::BBS | Flags::RMS_POLL;
        let display = p.flags_display();
        assert!(display.contains("SYSOP"));
        assert!(display.contains("BBS"));
        assert!(display.contains("RMS"));
    }

    #[test]
    fn rms_ssid_bits_default() {
        let p = Profile::new("N7LEM", Timestamp::UNIX_EPOCH);
        assert_eq!(p.rms_ssid_bits, 0);
    }

    #[test]
    fn rms_ssid_bits_serde() {
        let mut p = Profile::new("N7LEM", Timestamp::UNIX_EPOCH);
        p.rms_ssid_bits = 0b1010;
        let json = serde_json::to_string(&p).unwrap();
        let p2: Profile = serde_json::from_str(&json).unwrap();
        assert_eq!(p2.rms_ssid_bits, 0b1010);
    }

    #[test]
    fn serde_roundtrip() {
        let mut p = Profile::new("N7LEM", ts(1000));
        p.name = "Test User".into();
        p.homebbs = "VK2RZA.NSW.AUS.OC".into();
        p.flags = Flags::SYSOP | Flags::EXPERT;
        p.password_hash = "$argon2id$fake".into();

        let json = serde_json::to_string(&p).unwrap();
        let p2: Profile = serde_json::from_str(&json).unwrap();

        assert_eq!(p2.call, "N7LEM");
        assert_eq!(p2.name, "Test User");
        assert_eq!(p2.homebbs, "VK2RZA.NSW.AUS.OC");
        assert_eq!(p2.flags, Flags::SYSOP | Flags::EXPERT);
        assert_eq!(p2.password_hash, "$argon2id$fake");
    }

    #[test]
    fn parse_name_all_flags() {
        assert_eq!(Flags::parse_name("EXCLUDED"), Some(Flags::EXCLUDED));
        assert_eq!(Flags::parse_name("EXC"), Some(Flags::EXCLUDED));
        assert_eq!(Flags::parse_name("EXPERT"), Some(Flags::EXPERT));
        assert_eq!(Flags::parse_name("SYSOP"), Some(Flags::SYSOP));
        assert_eq!(Flags::parse_name("BBS"), Some(Flags::BBS));
        assert_eq!(Flags::parse_name("PMS"), Some(Flags::PMS));
        assert_eq!(Flags::parse_name("EMAIL"), Some(Flags::EMAIL));
        assert_eq!(Flags::parse_name("HOLDMAIL"), Some(Flags::HOLD_MAIL));
        assert_eq!(Flags::parse_name("RMS"), Some(Flags::RMS_POLL));
        assert_eq!(Flags::parse_name("APRSMFOR"), Some(Flags::APRS_MFOR));
        assert_eq!(Flags::parse_name("XX"), None);
    }

    #[test]
    fn display_name_roundtrip() {
        let flags = [
            Flags::EXCLUDED,
            Flags::EXPERT,
            Flags::SYSOP,
            Flags::BBS,
            Flags::PMS,
            Flags::EMAIL,
            Flags::HOLD_MAIL,
            Flags::RMS_POLL,
            Flags::APRS_MFOR,
        ];
        for f in flags {
            let name = f.display_name();
            assert_eq!(Flags::parse_name(name), Some(f), "roundtrip failed for {name}");
        }
    }

    #[test]
    fn set_and_clear_via_flags() {
        let mut p = Profile::new("N7LEM", Timestamp::UNIX_EPOCH);
        let all_flags = [
            Flags::EXCLUDED,
            Flags::EXPERT,
            Flags::SYSOP,
            Flags::BBS,
            Flags::PMS,
            Flags::EMAIL,
            Flags::HOLD_MAIL,
            Flags::RMS_POLL,
            Flags::APRS_MFOR,
        ];

        for f in &all_flags {
            p.set_flag(*f);
        }
        assert!(p.is_sysop());
        assert!(p.is_excluded());
        assert!(p.is_bbs());
        assert!(p.is_rms_poll());
        assert!(p.flags.contains(Flags::PMS));
        assert!(p.flags.contains(Flags::EMAIL));
        assert!(p.flags.contains(Flags::HOLD_MAIL));
        assert!(p.flags.contains(Flags::APRS_MFOR));
        assert!(p.flags.contains(Flags::EXPERT));

        for f in &all_flags {
            p.clear_flag(*f);
        }
        assert_eq!(p.flags, Flags::empty());
    }
}
