// SPDX-License-Identifier: ISC

//! Semantic chat message types for the pub/sub interface.
//!
//! A [`Message`] is the fundamental unit of the chat pub/sub system.
//! It has a [`Topic`], the originating station, and a [`MessageBody`]
//! describing what happened.  The chat server produces `Message` values for
//! local delivery and history, and builds them from the wire
//! [`Frame`](crate::chat::protocol::Frame)s it receives.

use bstr::BString;
use chatd_client::chat::Topic;
use urf::station;
use urf_mail::octets;

/// A semantic chat message, the unit of the pub/sub interface.
///
/// Produced by the chat server for local delivery and history recording.
#[derive(Debug, Clone, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageBody {
    /// A regular chat message broadcast to the topic.
    Text(BString),
    /// A private message directed at a specific user.
    Private {
        /// The intended recipient.
        dst: station::Id,
        /// The message text.
        text: BString,
    },
    /// A user joined the chat system.
    Join {
        /// The user's friendly name.
        name: BString,
        /// The user's QTH (location).
        qth: BString,
    },
    /// A user left the chat system.
    Leave {
        /// The user's friendly name.
        name: BString,
        /// The user's QTH (location).
        qth: BString,
    },
    /// A user changed their topic.
    TopicChange {
        /// The new topic.
        new_topic: Topic,
    },
}

impl Message {
    /// Attempt to construct a `Message` from a wire protocol frame.
    ///
    /// Returns `None` for frame types that don't map to user-visible
    /// messages (keepalive, poll, node-link, etc.).
    pub fn parse(frame: &crate::chat::protocol::Frame) -> Option<Self> {
        use crate::chat::protocol::FrameType;

        let node = frame.node;
        match (frame.frame_type, frame.fields.as_slice()) {
            (FrameType::Data, [origin, text @ ..]) if !text.is_empty() => {
                let origin = octets::parse::<station::Id>(origin)?;
                let text = BString::from(bstr::join(" ", text));
                Some(Self { origin, node, topic: Topic::default(), body: MessageBody::Text(text) })
            }
            (FrameType::Send, [origin, dst, text @ ..]) if !text.is_empty() => {
                let origin = octets::parse::<station::Id>(origin)?;
                let dst = octets::parse::<station::Id>(dst)?;
                let text = BString::from(bstr::join(" ", text));
                Some(Self {
                    origin,
                    node,
                    topic: Topic::default(),
                    body: MessageBody::Private { dst, text },
                })
            }
            (FrameType::Join, [origin, rest @ ..]) => {
                let origin = octets::parse::<station::Id>(origin)?;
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
                let origin = octets::parse::<station::Id>(origin)?;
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
                let origin = octets::parse::<station::Id>(origin)?;
                let new_topic = Topic::new(topic.clone());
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
                crate::chat::protocol::frame_topic(node, origin, new_topic.as_bstr())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_id(call: &str) -> station::Id {
        call.parse().unwrap()
    }

    #[test]
    fn text_message_to_frame_roundtrip() {
        let msg = Message {
            origin: test_id("W1AW"),
            node: test_id("N7LEM"),
            topic: Topic::default(),
            body: MessageBody::Text("Hello world".into()),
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
            body: MessageBody::Private { dst: test_id("N7LEM-2"), text: "Secret".into() },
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
            body: MessageBody::Join { name: "Hiram".into(), qth: "CT".into() },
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

        fn body() -> impl Strategy<Value = MessageBody> {
            let octets = |refused: &'static [u8], length| {
                let octet =
                    any::<u8>().prop_filter("not refused", |octet| !refused.contains(octet));
                prop::collection::vec(octet, 0..length).prop_map(BString::from)
            };
            let text = || octets(b"\r", 65);
            let word = || octets(b"\r ", 11);
            prop_oneof![
                text().prop_map(MessageBody::Text),
                (any::<station::Id>(), text())
                    .prop_map(|(dst, text)| MessageBody::Private { dst, text }),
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
            fn a_message_parses_back_from_its_frame(origin in any::<station::Id>(), node in any::<station::Id>(), body in body()) {
                let original = Message { origin, node, topic: Topic::default(), body };
                let wire = Frame::from(&original).encode();
                let frame = Frame::parse(wire.strip_suffix(b"\r").unwrap()).unwrap();
                prop_assert_eq!(Message::parse(&frame), Some(original));
            }

            #[test]
            fn any_frame_is_a_message_or_is_not(
                frame_type in frame_type(),
                node in any::<station::Id>(),
                fields in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..40), 0..5),
            ) {
                let fields = fields.into_iter().map(BString::from).collect();
                let _ = Message::parse(&Frame { frame_type, node, fields });
            }
        }
    }
}
