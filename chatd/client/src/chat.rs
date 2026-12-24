// SPDX-License-Identifier: ISC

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_topic_is_general() {
        let t = Topic::default();
        assert_eq!(t.as_str(), "General");
        assert_eq!(t.to_string(), "General");
    }

    #[test]
    fn topic_new() {
        let t = Topic::new("DX");
        assert_eq!(t.as_str(), "DX");
        assert_eq!(t.to_string(), "DX");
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
}
