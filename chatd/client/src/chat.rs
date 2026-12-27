// SPDX-License-Identifier: ISC

use urf::station;

/// An opaque chat topic.
///
/// Topics partition the chat namespace: users subscribe to a topic and see
/// only messages in that topic.
#[derive(Debug, Clone)]
pub struct Topic(String);

impl Topic {
    /// Create a new topic from a string.
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    /// The topic as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl PartialEq for Topic {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

impl Eq for Topic {}

impl std::hash::Hash for Topic {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_ascii_lowercase().hash(state);
    }
}

impl Ord for Topic {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let (ours, theirs) = (self.0.bytes(), other.0.bytes());
        ours.map(|b| b.to_ascii_lowercase()).cmp(theirs.map(|b| b.to_ascii_lowercase()))
    }
}

impl PartialOrd for Topic {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Default for Topic {
    fn default() -> Self {
        Self::new("General")
    }
}

impl std::fmt::Display for Topic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl<S: Into<String>> From<S> for Topic {
    fn from(s: S) -> Self {
        Self(s.into())
    }
}

impl PartialEq<str> for Topic {
    fn eq(&self, other: &str) -> bool {
        self.0.eq_ignore_ascii_case(other)
    }
}

impl PartialEq<&str> for Topic {
    fn eq(&self, other: &&str) -> bool {
        self.0.eq_ignore_ascii_case(other)
    }
}

/// Unique identifier for a chat link to a remote node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LinkId(pub u32);

/// A user connected to the chat system (local or remote).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    /// Station ID.
    pub id: station::Id,
    /// Friendly name.
    pub name: String,
    /// Location (QTH).
    pub qth: String,
    /// Node where this user resides.
    pub node: station::Id,
    /// Current topic.
    pub topic: Topic,
    pub via: Via,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Local,
    Link(LinkId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Life {
    Idle,
    Connecting,
    Greeting,
    Linked,
    Answering,
}

impl Life {
    pub fn is_linked(self) -> bool {
        matches!(self, Self::Linked)
    }

    pub fn is_idle(self) -> bool {
        matches!(self, Self::Idle)
    }

    pub fn is_answering(self) -> bool {
        matches!(self, Self::Answering)
    }

    #[must_use]
    pub fn answered(self) -> Self {
        match self {
            Self::Connecting | Self::Greeting | Self::Answering => Self::Linked,
            Self::Idle | Self::Linked => self,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Connecting => "Connecting",
            Self::Greeting => "Greeting",
            Self::Linked => "Linked",
            Self::Answering => "Answering",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_topic_is_general() {
        let t = Topic::default();
        assert_eq!(t.as_bstr(), "General");
    }

    #[test]
    fn topic_new() {
        let t = Topic::new("DX");
        assert_eq!(t.as_bstr(), "DX");
    }

    #[test]
    fn topic_from_string() {
        let t: Topic = "DX".into();
        assert_eq!(t, "DX");
    }

    #[test]
    fn topic_equality_with_str() {
        let t = Topic::new("General");
        assert_eq!(t, "General");
        assert_ne!(t, "Other");
    }

    #[test]
    fn a_topic_is_the_octets_it_was_made_of_and_only_its_ascii_letters_match_in_either_case() {
        let topic = Topic::new(b"Fran\xE7ais".to_vec());
        assert_eq!(topic.as_bstr(), b"Fran\xE7ais");
        assert_eq!(topic, Topic::new(b"FRAN\xE7AIS".to_vec()));
        assert_ne!(topic, Topic::new(b"FRAN\xC7AIS".to_vec()));
    }

    #[test]
    fn a_link_dialing_greeting_or_answering_is_linked_when_answered() {
        assert_eq!(Life::Connecting.answered(), Life::Linked);
        assert_eq!(Life::Greeting.answered(), Life::Linked);
        assert_eq!(Life::Answering.answered(), Life::Linked);
    }

    #[test]
    fn an_idle_or_linked_link_is_left_as_it_is_when_answered() {
        assert_eq!(Life::Idle.answered(), Life::Idle);
        assert_eq!(Life::Linked.answered(), Life::Linked);
    }
}
