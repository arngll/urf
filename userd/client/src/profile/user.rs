// SPDX-License-Identifier: ISC

//! User profile types.
//!
//! Defines the [`Profile`] type used to represent a BBS user account.
//! These are pure data types: password hashing and verification live
//! in `userd`.

use bstr::BString;
use jiff::Timestamp;

use urf_mail::{ha, message};

use urf::station;

/// A user profile stored in the profile database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Callsign of the user.
    pub call: station::Callsign,
    /// User's real name.
    pub name: BString,
    /// Home BBS (e.g. "VK2RZA.NSW.AUS.OC").
    pub homebbs: Option<message::At>,
    pub hier: Option<ha::Bbs>,
    /// Location (QTH).
    pub qth: BString,
    /// ZIP/postal code.
    pub zip: BString,
    /// Whether this user wants terse prompts.
    pub expert: bool,
    /// Lines per page for output (0 = no paging).
    pub page_len: u16,
    /// Last login time.
    pub last_connected: Option<Timestamp>,
    /// Account creation time.
    pub created: Timestamp,
    /// Inbound connection count.
    pub connects_in: u32,
}

impl Profile {
    /// Create a new profile with defaults.
    pub fn new(operator: &station::Callsign, now: Timestamp) -> Self {
        Self {
            call: *operator,
            name: BString::default(),
            homebbs: None,
            hier: None,
            qth: BString::default(),
            zip: BString::default(),
            expert: false,
            page_len: 20,
            last_connected: None,
            created: now,
            connects_in: 0,
        }
    }

    pub fn home_address(&self) -> Option<&message::At> {
        self.hier.as_ref().map(ha::Bbs::as_at).or(self.homebbs.as_ref())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub name: Option<BString>,
    pub homebbs: Option<Option<message::At>>,
    pub hier: Option<Option<ha::Bbs>>,
    pub qth: Option<BString>,
    pub zip: Option<BString>,
    pub page_len: Option<u16>,
    pub expert: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    HomeBbs(message::At),
    Area(BString),
    Zip(BString),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub call: station::Callsign,
    pub name: Option<Said<BString>>,
    pub homebbs: Option<Said<message::At>>,
    pub hier: Option<ha::Bbs>,
    pub qth: Option<Said<BString>>,
    pub zip: Option<Said<BString>>,
}

impl Known {
    pub fn home_address(self) -> Option<Said<message::At>> {
        match self.hier {
            Some(hier) => Some(Said { value: hier.into(), source: Source::Profile }),
            None => self.homebbs,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said<T> {
    pub value: T,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Profile,
    WhitePages,
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::station::testing::who;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).expect("valid timestamp")
    }

    #[test]
    fn new_defaults() {
        assert_eq!(
            Profile::new(&who("n7lem"), ts(1000)),
            Profile {
                call: who("N7LEM"),
                name: BString::default(),
                homebbs: None,
                hier: None,
                qth: BString::default(),
                zip: BString::default(),
                expert: false,
                page_len: 20,
                last_connected: None,
                created: ts(1000),
                connects_in: 0,
            }
        );
    }

    #[test]
    fn case_normalization() {
        let p = Profile::new(&who("vk2dot"), Timestamp::UNIX_EPOCH);
        assert_eq!(p.call.as_str(), "VK2DOT");
    }
}
