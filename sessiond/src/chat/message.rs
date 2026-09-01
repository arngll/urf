// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Semantic chat message types for the pub/sub interface.
//!
//! A [`Message`] is the fundamental unit of the chat pub/sub system.
//! It carries a [`Topic`], the originating station, and a [`MessageBody`]
//! describing what happened.  The engine produces `Message` values for
//! local delivery and history; the bridge task converts between
//! `Message` and wire [`Frame`](crate::chat::protocol::Frame) at the IO boundary.

use crate::types::station;

/// An opaque chat topic.
///
/// Topics partition the chat namespace — users subscribe to a topic and
/// see only messages in that topic.  The empty topic is the default
/// ("lobby").
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Topic(String);

impl Topic {
    /// The default (empty) topic — the lobby.
    pub const DEFAULT: Topic = Topic(String::new());

    /// Create a new topic from a string.
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    /// Whether this is the default (empty) topic.
    pub fn is_default(&self) -> bool {
        self.0.is_empty()
    }

    /// The topic as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Topic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() { f.write_str("(none)") } else { f.write_str(&self.0) }
    }
}

impl<S: Into<String>> From<S> for Topic {
    fn from(s: S) -> Self {
        Self(s.into())
    }
}

impl PartialEq<str> for Topic {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Topic {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// A semantic chat message — the unit of the pub/sub interface.
///
/// Produced by the engine for local delivery and history recording.
/// Consumed by local user output formatting and by the bridge task
/// for wire encoding.
#[derive(Debug, Clone)]
pub struct Message {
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
#[derive(Debug, Clone)]
pub enum MessageBody {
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
    pub fn format_display(&self) -> String {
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
    pub fn parse(frame: &crate::chat::protocol::Frame) -> Option<Self> {
        use crate::chat::protocol::FrameType;

        let node = station::Id::parse(&frame.node).ok()?;
        match frame.frame_type {
            FrameType::Data if frame.fields.len() >= 2 => {
                let origin = station::Id::parse(&frame.fields[0]).ok()?;
                let text = frame.fields[1..].join(" ");
                Some(Message {
                    origin,
                    node,
                    topic: Topic::default(),
                    body: MessageBody::Text(text),
                })
            }
            FrameType::Send if frame.fields.len() >= 3 => {
                let origin = station::Id::parse(&frame.fields[0]).ok()?;
                let dst = station::Id::parse(&frame.fields[1]).ok()?;
                let text = frame.fields[2..].join(" ");
                Some(Message {
                    origin,
                    node,
                    topic: Topic::default(),
                    body: MessageBody::Private { dst, text },
                })
            }
            FrameType::Join if !frame.fields.is_empty() => {
                let origin = station::Id::parse(&frame.fields[0]).ok()?;
                let name = frame.fields.get(1).cloned().unwrap_or_default();
                let qth = frame.fields.get(2).cloned().unwrap_or_default();
                Some(Message {
                    origin,
                    node,
                    topic: Topic::default(),
                    body: MessageBody::Join { name, qth },
                })
            }
            FrameType::Leave if !frame.fields.is_empty() => {
                let origin = station::Id::parse(&frame.fields[0]).ok()?;
                let name = frame.fields.get(1).cloned().unwrap_or_default();
                let qth = frame.fields.get(2).cloned().unwrap_or_default();
                Some(Message {
                    origin,
                    node,
                    topic: Topic::default(),
                    body: MessageBody::Leave { name, qth },
                })
            }
            FrameType::Topic if frame.fields.len() >= 2 => {
                let origin = station::Id::parse(&frame.fields[0]).ok()?;
                let new_topic = Topic::new(&frame.fields[1]);
                Some(Message {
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
        let node = msg.node.to_string();
        let origin = msg.origin.to_string();
        match &msg.body {
            MessageBody::Text(text) => crate::chat::protocol::frame_data(&node, &origin, text),
            MessageBody::Private { dst, text } => {
                crate::chat::protocol::frame_send(&node, &origin, &dst.to_string(), text)
            }
            MessageBody::Join { name, qth } => {
                crate::chat::protocol::frame_join(&node, &origin, name, qth)
            }
            MessageBody::Leave { name, qth } => {
                crate::chat::protocol::frame_leave(&node, &origin, name, qth)
            }
            MessageBody::TopicChange { new_topic } => {
                crate::chat::protocol::frame_topic(&node, &origin, new_topic.as_str())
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
    fn topic_default_is_empty() {
        let t = Topic::default();
        assert!(t.is_default());
        assert_eq!(t.as_str(), "");
        assert_eq!(t.to_string(), "(none)");
    }

    #[test]
    fn topic_new() {
        let t = Topic::new("General");
        assert!(!t.is_default());
        assert_eq!(t.as_str(), "General");
        assert_eq!(t.to_string(), "General");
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
        assert_eq!(frame.node, "N7LEM");
        assert_eq!(frame.fields[0], "W1AW");
        assert_eq!(frame.fields[1], "Hello world");

        let roundtrip = Message::parse(&frame).unwrap();
        assert_eq!(roundtrip.origin, msg.origin);
        assert_eq!(roundtrip.node, msg.node);
        assert!(matches!(roundtrip.body, MessageBody::Text(ref t) if t == "Hello world"));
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

        let roundtrip = Message::parse(&frame).unwrap();
        assert_eq!(roundtrip.origin, msg.origin);
        if let MessageBody::Private { dst, text } = &roundtrip.body {
            assert_eq!(*dst, test_id("N7LEM-2"));
            assert_eq!(text, "Secret");
        } else {
            panic!("expected Private");
        }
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

        let roundtrip = Message::parse(&frame).unwrap();
        assert_eq!(roundtrip.origin, msg.origin);
        if let MessageBody::Join { name, qth } = &roundtrip.body {
            assert_eq!(name, "Hiram");
            assert_eq!(qth, "CT");
        } else {
            panic!("expected Join");
        }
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

        let roundtrip = Message::parse(&frame).unwrap();
        if let MessageBody::TopicChange { new_topic } = &roundtrip.body {
            assert_eq!(*new_topic, "DX");
        } else {
            panic!("expected TopicChange");
        }
    }

    #[test]
    fn non_message_frame_returns_none() {
        let frame = crate::chat::protocol::frame_keepalive("N7LEM", "VK2DOT", "v1.0");
        assert!(Message::parse(&frame).is_none());
    }
}
