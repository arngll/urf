// SPDX-License-Identifier: MIT

//! User profile types.
//!
//! Defines the [`Profile`] type used to represent a BBS user account.
//! These are pure data types: password hashing and verification live
//! in `crate::apps::auth`.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::types::{message, station};

/// A user profile stored in the profile database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    /// Callsign of the user.
    pub call: station::Callsign,
    /// User's real name.
    pub name: String,
    /// Home BBS hierarchical address (e.g. "VK2RZA.NSW.AUS.OC").
    pub homebbs: String,
    /// Location (QTH).
    pub qth: String,
    /// ZIP/postal code.
    pub zip: String,
    /// Whether this user wants terse prompts.
    #[serde(default)]
    pub expert: bool,
    /// Lines per page for output (0 = no paging).
    pub page_len: u16,
    /// Message ID watermark — last message listed.
    pub last_listed: u32,
    /// Last login time.
    pub last_connected: Option<Timestamp>,
    /// Account creation time.
    pub created: Timestamp,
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
    pub fn is_blank(&self) -> bool {
        self.name.is_empty()
            && self.homebbs.is_empty()
            && self.qth.is_empty()
            && self.zip.is_empty()
    }

    /// Create a new profile with defaults.
    pub fn new(operator: &station::Callsign, now: Timestamp) -> Self {
        Self {
            call: operator.clone(),
            name: String::new(),
            homebbs: String::new(),
            qth: String::new(),
            zip: String::new(),
            expert: false,
            page_len: 20,
            last_listed: 0,
            last_connected: None,
            created: now,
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::who;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).expect("valid timestamp")
    }

    #[test]
    fn new_defaults() {
        let now = ts(1000);
        let p = Profile::new(&who("n7lem"), now);
        assert_eq!(p.call.as_str(), "N7LEM");
        assert_eq!(p.page_len, 20);
        assert_eq!(p.last_listed, 0);
        assert_eq!(p.created, now);
        assert_eq!(p.last_connected, None);
        assert!(p.name.is_empty());
        assert!(p.homebbs.is_empty());
        assert!(!p.expert);
    }

    #[test]
    fn case_normalization() {
        let p = Profile::new(&who("vk2dot"), Timestamp::UNIX_EPOCH);
        assert_eq!(p.call.as_str(), "VK2DOT");
    }

    #[test]
    fn serde_roundtrip() {
        let mut p = Profile::new(&who("N7LEM"), ts(1000));
        p.name = "Test User".into();
        p.homebbs = "VK2RZA.NSW.AUS.OC".into();
        p.expert = true;

        let json = serde_json::to_string(&p).unwrap();
        let p2: Profile = serde_json::from_str(&json).unwrap();

        assert_eq!(p2.call.as_str(), "N7LEM");
        assert_eq!(p2.name, "Test User");
        assert_eq!(p2.homebbs, "VK2RZA.NSW.AUS.OC");
        assert!(p2.expert);
    }

    #[test]
    fn increment_stat_counts_the_type_and_the_total() {
        let mut p = Profile::new(&who("N7LEM"), Timestamp::UNIX_EPOCH);
        p.increment_stat("received", message::Type::Bulletin);
        p.increment_stat("received", message::Type::Personal);
        assert_eq!(p.msgs_received, [1, 1, 0, 2]);
        assert_eq!(p.msgs_sent, [0; 4]);
    }
}
