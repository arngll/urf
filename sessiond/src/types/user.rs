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
pub(crate) struct Profile {
    /// Callsign of the user.
    pub call: station::Callsign,
    /// User's real name.
    pub name: String,
    /// Home BBS hierarchical address (e.g. "VK2RZA.NSW.AUS.OC").
    #[serde(with = "message::blank_or")]
    pub homebbs: Option<message::At>,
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
    pub last_listed: message::Id,
    /// Last login time.
    pub last_connected: Option<Timestamp>,
    /// Account creation time.
    pub created: Timestamp,
    /// Inbound connection count.
    #[serde(default)]
    pub connects_in: u32,
}

impl Profile {
    pub(crate) fn is_blank(&self) -> bool {
        self.name.is_empty() && self.homebbs.is_none() && self.qth.is_empty() && self.zip.is_empty()
    }

    /// Create a new profile with defaults.
    pub(crate) fn new(operator: &station::Callsign, now: Timestamp) -> Self {
        Self {
            call: operator.clone(),
            name: String::new(),
            homebbs: None,
            qth: String::new(),
            zip: String::new(),
            expert: false,
            page_len: 20,
            last_listed: message::Id(0),
            last_connected: None,
            created: now,
            connects_in: 0,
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
        assert_eq!(p.last_listed, message::Id(0));
        assert_eq!(p.created, now);
        assert_eq!(p.last_connected, None);
        assert!(p.name.is_empty());
        assert!(p.homebbs.is_none());
        assert!(!p.expert);
    }

    #[test]
    fn case_normalization() {
        let p = Profile::new(&who("vk2dot"), Timestamp::UNIX_EPOCH);
        assert_eq!(p.call.as_str(), "VK2DOT");
    }

    #[test]
    fn profile_homebbs_is_normalized_at_deserialization() {
        let profile = Profile::new(&who("N7LEM"), ts(1000));
        let mut json = serde_json::to_value(profile).unwrap();
        json["homebbs"] = serde_json::json!("w1aw.ct.usa.noam");
        let parsed: Profile = serde_json::from_value(json).unwrap();
        assert_eq!(serde_json::to_value(parsed).unwrap()["homebbs"], "W1AW.CT.USA.NOAM");
    }

    proptest::proptest! {
        #[test]
        fn optional_homebbs_keeps_the_existing_json_format(home in proptest::option::of("[a-zA-Z0-9.#]{1,30}")) {
            let mut profile = Profile::new(&who("N7LEM"), ts(1000));
            profile.homebbs = home.as_deref().and_then(message::At::new);
            let json = serde_json::to_value(&profile).unwrap();
            let expected = home.unwrap_or_default().to_ascii_uppercase();
            proptest::prop_assert_eq!(&json["homebbs"], &serde_json::json!(expected));
            let decoded: Profile = serde_json::from_value(json).unwrap();
            proptest::prop_assert_eq!(decoded.homebbs, profile.homebbs);
        }
    }

    #[test]
    fn serde_roundtrip() {
        let mut p = Profile::new(&who("N7LEM"), ts(1000));
        p.name = "Test User".into();
        p.homebbs = message::At::new("VK2RZA.NSW.AUS.OC");
        p.expert = true;

        let json = serde_json::to_string(&p).unwrap();
        let p2: Profile = serde_json::from_str(&json).unwrap();

        assert_eq!(p2.call.as_str(), "N7LEM");
        assert_eq!(p2.name, "Test User");
        assert_eq!(p2.homebbs, message::At::new("VK2RZA.NSW.AUS.OC"));
        assert!(p2.expert);
    }
}
