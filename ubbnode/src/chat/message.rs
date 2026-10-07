// SPDX-License-Identifier: ISC

//! Semantic chat message types for the pub/sub interface.
//!
//! A [`Message`] is the fundamental unit of the chat pub/sub system.
//! It has a [`Topic`], the originating station, and a [`MessageBody`]
//! describing what happened.  The engine produces `Message` values for
//! local delivery and history; the bridge task converts between
//! `Message` and wire [`Frame`](crate::chat::protocol::Frame) at the IO boundary.

use urf::types::station;

/// An opaque chat topic.
///
/// Topics partition the chat namespace — users subscribe to a topic and
/// see only messages in that topic.
#[derive(Debug, Clone)]
pub(crate) struct Topic(String);

impl Topic {
    /// Create a new topic from a string.
    pub(crate) fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    /// The topic as a string slice.
    pub(crate) fn as_str(&self) -> &str {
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

/// A semantic chat message — the unit of the pub/sub interface.
///
/// Produced by the engine for local delivery and history recording.
/// Consumed by local user output formatting and by the bridge task
/// for wire encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    /// The station that originated this message.
    pub origin: station::Id,
    /// The node the originator resides on.
    pub node: station::Id,
    /// The topic this message belongs to.
    pub topic: Topic,
    /// The message payload.
    pub body: MessageBody,
}

/// The payload of a chat [`Message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MessageBody {
    /// A regular chat message broadcast to the topic.
    Text(String),
    /// A private message directed at a specific user.
    Private {
        /// The intended recipient.
        dst: station::Id,
        /// The message text.
        text: String,
    },
    /// A user joined the chat system.
    Join {
        /// The user's friendly name.
        name: String,
        /// The user's QTH (location).
        qth: String,
    },
    /// A user left the chat system.
    Leave {
        /// The user's friendly name.
        name: String,
        /// The user's QTH (location).
        qth: String,
    },
    /// A user changed their topic.
    TopicChange {
        /// The new topic.
        new_topic: Topic,
    },
}

impl Message {
    /// Format this message for display to a local user.
    ///
    /// The output includes a trailing newline.
    pub(crate) fn format_display(&self) -> String {
        match &self.body {
            MessageBody::Text(text) => format!("{}: {text}\n", self.origin),
            MessageBody::Private { text, .. } => {
                format!("*** Private from {}: {text}\n", self.origin)
            }
            MessageBody::Join { .. } => {
                if self.origin == self.node {
                    format!("*** {} has joined the chat\n", self.origin)
                } else {
                    format!("*** {} ({}) has joined the chat\n", self.origin, self.node)
                }
            }
            MessageBody::Leave { .. } => {
                if self.origin == self.node {
                    format!("*** {} has left the chat\n", self.origin)
                } else {
                    format!("*** {} ({}) has left the chat\n", self.origin, self.node)
                }
            }
            MessageBody::TopicChange { new_topic } => {
                format!("*** {} changed topic to {new_topic}\n", self.origin)
            }
        }
    }

    /// Attempt to construct a `Message` from a wire protocol frame.
    ///
    /// Returns `None` for frame types that don't map to user-visible
    /// messages (keepalive, poll, node-link, etc.).
    pub(crate) fn parse(frame: &crate::chat::protocol::Frame) -> Option<Self> {
        use crate::chat::protocol::FrameType;

        let node = frame.node;
        match (frame.frame_type, frame.fields.as_slice()) {
            (FrameType::Data, [origin, text @ ..]) if !text.is_empty() => {
                let origin = station::Id::parse(origin).ok()?;
                let text = text.join(" ");
                Some(Self { origin, node, topic: Topic::default(), body: MessageBody::Text(text) })
            }
            (FrameType::Send, [origin, dst, text @ ..]) if !text.is_empty() => {
                let origin = station::Id::parse(origin).ok()?;
                let dst = station::Id::parse(dst).ok()?;
                let text = text.join(" ");
                Some(Self {
                    origin,
                    node,
                    topic: Topic::default(),
                    body: MessageBody::Private { dst, text },
                })
            }
            (FrameType::Join, [origin, rest @ ..]) => {
                let origin = station::Id::parse(origin).ok()?;
                let name = rest.first().cloned().unwrap_or_default();
                let qth = rest.get(1).cloned().unwrap_or_default();
                Some(Self {
                    origin,
                    node,
                    topic: Topic::default(),
                    body: MessageBody::Join { name, qth },
                })
            }
            (FrameType::Leave, [origin, rest @ ..]) => {
                let origin = station::Id::parse(origin).ok()?;
                let name = rest.first().cloned().unwrap_or_default();
                let qth = rest.get(1).cloned().unwrap_or_default();
                Some(Self {
                    origin,
                    node,
                    topic: Topic::default(),
                    body: MessageBody::Leave { name, qth },
                })
            }
            (FrameType::Topic, [origin, topic, ..]) => {
                let origin = station::Id::parse(origin).ok()?;
                let new_topic = Topic::new(topic);
                Some(Self {
                    origin,
                    node,
                    topic: Topic::default(),
                    body: MessageBody::TopicChange { new_topic },
                })
            }
            _ => None,
        }
    }
}

impl From<&Message> for crate::chat::protocol::Frame {
    fn from(msg: &Message) -> Self {
        let (node, origin) = (&msg.node, &msg.origin);
        match &msg.body {
            MessageBody::Text(text) => crate::chat::protocol::frame_data(node, origin, text),
            MessageBody::Private { dst, text } => {
                crate::chat::protocol::frame_send(node, origin, dst, text)
            }
            MessageBody::Join { name, qth } => {
                crate::chat::protocol::frame_join(node, origin, name, qth)
            }
            MessageBody::Leave { name, qth } => {
                crate::chat::protocol::frame_leave(node, origin, name, qth)
            }
            MessageBody::TopicChange { new_topic } => {
                crate::chat::protocol::frame_topic(node, origin, new_topic.as_str())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_id(call: &str) -> station::Id {
        station::Id::parse(call).unwrap()
    }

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

    #[test]
    fn format_text_message() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("N7LEM"),
            topic: Topic::default(),
            body: MessageBody::Text("Hello world".to_string()),
        };
        assert_eq!(msg.format_display(), "W1AW: Hello world\n");
    }

    #[test]
    fn format_private_message() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("N7LEM"),
            topic: Topic::default(),
            body: MessageBody::Private { dst: test_id("N7LEM-2"), text: "Secret".to_string() },
        };
        assert_eq!(msg.format_display(), "*** Private from W1AW: Secret\n");
    }

    #[test]
    fn format_local_join() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("W1AW"),
            topic: Topic::default(),
            body: MessageBody::Join { name: "Hiram".to_string(), qth: String::new() },
        };
        assert_eq!(msg.format_display(), "*** W1AW has joined the chat\n");
    }

    #[test]
    fn format_remote_join() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("VK2DOT"),
            topic: Topic::default(),
            body: MessageBody::Join { name: "Hiram".to_string(), qth: String::new() },
        };
        assert_eq!(msg.format_display(), "*** W1AW (VK2DOT) has joined the chat\n");
    }

    #[test]
    fn format_leave() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("W1AW"),
            topic: Topic::default(),
            body: MessageBody::Leave { name: "Hiram".to_string(), qth: String::new() },
        };
        assert_eq!(msg.format_display(), "*** W1AW has left the chat\n");
    }

    #[test]
    fn format_topic_change() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("N7LEM"),
            topic: Topic::default(),
            body: MessageBody::TopicChange { new_topic: Topic::new("DX") },
        };
        assert_eq!(msg.format_display(), "*** W1AW changed topic to DX\n");
    }

    #[test]
    fn text_message_to_frame_roundtrip() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("N7LEM"),
            topic: Topic::default(),
            body: MessageBody::Text("Hello world".to_string()),
        };
        let frame = crate::chat::protocol::Frame::from(&msg);
        assert_eq!(frame.frame_type, crate::chat::protocol::FrameType::Data);
        assert_eq!(frame.node.to_string(), "N7LEM");
        assert_eq!(frame.fields[0], "W1AW");
        assert_eq!(frame.fields[1], "Hello world");

        assert_eq!(Message::parse(&frame), Some(msg));
    }

    #[test]
    fn private_message_to_frame_roundtrip() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("N7LEM"),
            topic: Topic::default(),
            body: MessageBody::Private { dst: test_id("N7LEM-2"), text: "Secret".to_string() },
        };
        let frame = crate::chat::protocol::Frame::from(&msg);
        assert_eq!(frame.frame_type, crate::chat::protocol::FrameType::Send);

        assert_eq!(Message::parse(&frame), Some(msg));
    }

    #[test]
    fn join_message_to_frame_roundtrip() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("N7LEM"),
            topic: Topic::default(),
            body: MessageBody::Join { name: "Hiram".to_string(), qth: "CT".to_string() },
        };
        let frame = crate::chat::protocol::Frame::from(&msg);
        assert_eq!(frame.frame_type, crate::chat::protocol::FrameType::Join);

        assert_eq!(Message::parse(&frame), Some(msg));
    }

    #[test]
    fn topic_change_to_frame_roundtrip() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("N7LEM"),
            topic: Topic::default(),
            body: MessageBody::TopicChange { new_topic: Topic::new("DX") },
        };
        let frame = crate::chat::protocol::Frame::from(&msg);
        assert_eq!(frame.frame_type, crate::chat::protocol::FrameType::Topic);

        assert_eq!(Message::parse(&frame), Some(msg));
    }

    #[test]
    fn non_message_frame_returns_none() {
        let frame =
            crate::chat::protocol::frame_keepalive(&test_id("N7LEM"), &test_id("VK2DOT"), "v1.0");
        assert_eq!(Message::parse(&frame), None);
    }

    mod properties {
        use super::*;
        use crate::chat::protocol::{Frame, FrameType};
        use proptest::prelude::*;

        fn id() -> impl Strategy<Value = station::Id> {
            ("[A-Z0-9]{1,6}", 0u8..=15).prop_map(|(call, ssid)| {
                station::Id::new(
                    station::Callsign::new(&call).unwrap(),
                    station::Ssid::from_repr(ssid).unwrap(),
                )
            })
        }

        fn body() -> impl Strategy<Value = MessageBody> {
            let text = || "[^\r]{0,64}";
            let word = || "[^\r ]{0,10}";
            prop_oneof![
                text().prop_map(MessageBody::Text),
                (id(), text()).prop_map(|(dst, text)| MessageBody::Private { dst, text }),
                (word(), text()).prop_map(|(name, qth)| MessageBody::Join { name, qth }),
                (word(), text()).prop_map(|(name, qth)| MessageBody::Leave { name, qth }),
                text().prop_map(|topic| MessageBody::TopicChange { new_topic: Topic::new(topic) }),
            ]
        }

        fn frame_type() -> impl Strategy<Value = FrameType> {
            any::<u8>().prop_filter_map("a frame type", FrameType::from_repr)
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn a_message_parses_back_from_its_frame(origin in id(), node in id(), body in body()) {
                let original = Message { origin, node, topic: Topic::default(), body };
                let wire = Frame::from(&original).encode();
                let frame = Frame::parse(wire.strip_suffix(b"\r").unwrap()).unwrap();
                prop_assert_eq!(Message::parse(&frame), Some(original));
            }

            #[test]
            fn any_frame_is_a_message_or_is_not(
                frame_type in frame_type(),
                node in id(),
                fields in proptest::collection::vec(any::<String>(), 0..5),
            ) {
                let _ = Message::parse(&Frame { frame_type, node, fields });
            }
        }
    }
}
