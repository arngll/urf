// SPDX-License-Identifier: ISC

//! Wire protocol codec for the BPQ Chat system.
//!
//! Frame format: `\x01` + type byte + `NODE FIELD1 FIELD2...` + `\r`
//!
//! Uses the `^A` + type byte wire format.

use urf::types::netrom;

use urf::types::station;
use winnow::binary::u8 as byte;
use winnow::combinator::{opt, preceded};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{rest, take_till};

/// Format marker byte (SOH / ^A).
pub(crate) const FORMAT: u8 = 0x01;

/// Chat wire protocol frame types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::FromRepr, num_enum::IntoPrimitive)]
#[repr(u8)]
pub(crate) enum FrameType {
    /// User joined — `^AJ node user name qth`
    Join = b'J',
    /// User left — `^AL node user name qth`
    Leave = b'L',
    /// Node linked — `^AN node remote_node alias [version]`
    NodeLink = b'N',
    /// Node unlinked — `^AQ node remote_node alias`
    NodeUnlink = b'Q',
    /// Chat data — `^AD node user text`
    Data = b'D',
    /// Private message — `^AS node from to text`
    Send = b'S',
    /// Topic change — `^AT node user topic`
    Topic = b'T',
    /// User info — `^AI node user name qth`
    UserInfo = b'I',
    /// Keepalive — `^AK node remote version`
    Keepalive = b'K',
    /// Poll request — `^AP node remote`
    Poll = b'P',
    /// Poll response — `^AR node remote`
    PollResp = b'R',
}

impl FrameType {
    fn parse_fields(self, text: &str) -> Vec<String> {
        let count = match self {
            Self::Join | Self::Leave | Self::NodeLink | Self::Send | Self::UserInfo => 3,
            Self::Data | Self::Topic | Self::Keepalive | Self::NodeUnlink => 2,
            Self::Poll | Self::PollResp => 1,
        };
        text.splitn(count, ' ').map(str::to_owned).collect()
    }
}

/// A parsed chat wire protocol frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    pub frame_type: FrameType,
    pub node: station::Id,
    pub fields: Vec<String>,
}

impl Frame {
    /// Parse a raw frame from wire data.
    ///
    /// Expected format: `\x01` + type byte + `NODE FIELD1 FIELD2...`
    /// The trailing `\r` should already be stripped.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        let mut input = data;
        let frame_type = preceded(FORMAT, byte::<_, ContextError>.verify_map(FrameType::from_repr))
            .parse_next(&mut input)
            .ok()?;
        let text = std::str::from_utf8(input).ok()?.trim_end_matches('\r');
        let mut input = text;
        let (node, fields): (&str, Option<&str>) =
            (take_till::<_, _, ContextError>(1.., ' '), opt(preceded(' ', rest)))
                .parse_next(&mut input)
                .ok()?;
        let fields = fields.map(|fields| frame_type.parse_fields(fields));
        let node = station::Id::parse(node).ok()?;
        Some(Self { frame_type, node, fields: fields.unwrap_or_default() })
    }

    /// Encode this frame to wire format (without trailing \r).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(FORMAT);
        out.push(u8::from(self.frame_type));
        out.extend_from_slice(self.node.to_string().as_bytes());
        for field in &self.fields {
            out.push(b' ');
            out.extend_from_slice(field.as_bytes());
        }
        out.push(b'\r');
        out
    }
}

/// A structured message on a chat link (either direction).
///
/// This replaces raw `Vec<u8>` / `Bytes` on link IO channels.
/// The encoding/decoding boundary (`\r`-delimited wire format) lives
/// in the bridge task, not in the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkMessage {
    /// A structured chat protocol frame.
    Frame(Frame),
    /// Handshake text (`*RTL`, `OK`, or connect-script lines).
    /// Sent on the wire as `{text}\r`.
    Handshake(String),
}

impl From<&Frame> for LinkMessage {
    fn from(frame: &Frame) -> Self {
        Self::Frame(frame.clone())
    }
}

impl From<&str> for LinkMessage {
    fn from(text: &str) -> Self {
        Self::Handshake(text.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outbound {
    Message(LinkMessage),
    Close(Ending),
    Linked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ending {
    Refused,
    Looped,
}

impl LinkMessage {
    /// Encode this message to wire format (with trailing `\r`).
    pub(crate) fn encode(&self) -> Vec<u8> {
        match self {
            Self::Frame(frame) => frame.encode(),
            Self::Handshake(text) => {
                let mut out = Vec::with_capacity(text.len() + 1);
                out.extend_from_slice(text.as_bytes());
                out.push(b'\r');
                out
            }
        }
    }

    /// Parse a single `\r`-delimited line (with trailing `\r` already stripped).
    ///
    /// Returns `None` for empty lines.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        if data.is_empty() {
            return None;
        }
        Some(
            Frame::parse(data)
                .map(LinkMessage::Frame)
                .unwrap_or_else(|| Self::Handshake(String::from_utf8_lossy(data).into_owned())),
        )
    }
}

/// Build a Join frame.
pub(crate) fn frame_join(node: &station::Id, user: &station::Id, name: &str, qth: &str) -> Frame {
    Frame {
        frame_type: FrameType::Join,
        node: *node,
        fields: vec![user.to_string(), name.to_string(), qth.to_string()],
    }
}

/// Build a Leave frame.
pub(crate) fn frame_leave(node: &station::Id, user: &station::Id, name: &str, qth: &str) -> Frame {
    Frame {
        frame_type: FrameType::Leave,
        node: *node,
        fields: vec![user.to_string(), name.to_string(), qth.to_string()],
    }
}

/// Build a Data (chat message) frame.
pub(crate) fn frame_data(node: &station::Id, user: &station::Id, text: &str) -> Frame {
    Frame {
        frame_type: FrameType::Data,
        node: *node,
        fields: vec![user.to_string(), text.to_string()],
    }
}

/// Build a Send (private message) frame.
pub(crate) fn frame_send(
    node: &station::Id,
    from: &station::Id,
    to: &station::Id,
    text: &str,
) -> Frame {
    Frame {
        frame_type: FrameType::Send,
        node: *node,
        fields: vec![from.to_string(), to.to_string(), text.to_string()],
    }
}

/// Build a Topic change frame.
pub(crate) fn frame_topic(node: &station::Id, user: &station::Id, topic: &str) -> Frame {
    Frame {
        frame_type: FrameType::Topic,
        node: *node,
        fields: vec![user.to_string(), topic.to_string()],
    }
}

/// Build a NodeLink frame.
pub(crate) fn frame_node_link(
    node: &station::Id,
    remote: &station::Id,
    alias: Option<&netrom::Alias>,
    version: &str,
) -> Frame {
    let mut fields = vec![remote.to_string(), alias.map_or_else(String::new, ToString::to_string)];
    if !version.is_empty() {
        fields.push(version.to_string());
    }
    Frame { frame_type: FrameType::NodeLink, node: *node, fields }
}

/// Build a NodeUnlink frame.
pub(crate) fn frame_node_unlink(
    node: &station::Id,
    remote: &station::Id,
    alias: Option<&netrom::Alias>,
) -> Frame {
    let fields = vec![remote.to_string(), alias.map_or_else(String::new, ToString::to_string)];
    Frame { frame_type: FrameType::NodeUnlink, node: *node, fields }
}

/// Build a Keepalive frame.
pub(crate) fn frame_keepalive(node: &station::Id, remote: &station::Id, version: &str) -> Frame {
    Frame {
        frame_type: FrameType::Keepalive,
        node: *node,
        fields: vec![remote.to_string(), version.to_string()],
    }
}

/// Build a PollResp frame.
pub(crate) fn frame_poll_resp(node: &station::Id, remote: &station::Id) -> Frame {
    Frame { frame_type: FrameType::PollResp, node: *node, fields: vec![remote.to_string()] }
}

/// Build a UserInfo frame.
pub(crate) fn frame_user_info(
    node: &station::Id,
    user: &station::Id,
    name: &str,
    qth: &str,
) -> Frame {
    Frame {
        frame_type: FrameType::UserInfo,
        node: *node,
        fields: vec![user.to_string(), name.to_string(), qth.to_string()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod properties;

    fn id(text: &str) -> station::Id {
        station::Id::parse(text).unwrap()
    }

    #[test]
    fn parse_join_frame() {
        let data = b"\x01JMYNODE USER1 John Sydney";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Join);
        assert_eq!(frame.node.to_string(), "MYNODE");
        assert_eq!(frame.fields, vec!["USER1", "John", "Sydney"]);
    }

    #[test]
    fn parse_leave_frame() {
        let data = b"\x01LMYNODE USER1 John Sydney";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Leave);
        assert_eq!(frame.node.to_string(), "MYNODE");
    }

    #[test]
    fn parse_data_frame() {
        let data = b"\x01DMYNODE USER1 Hello world!";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Data);
        assert_eq!(frame.node.to_string(), "MYNODE");
        assert_eq!(frame.fields, vec!["USER1", "Hello world!"]);
    }

    #[test]
    fn parse_send_frame() {
        let data = b"\x01SMYNODE FROM TO message text";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Send);
        assert_eq!(frame.fields[0], "FROM");
        assert_eq!(frame.fields[1], "TO");
    }

    #[test]
    fn parse_topic_frame() {
        let data = b"\x01TMYNODE USER1 General";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Topic);
        assert_eq!(frame.fields, vec!["USER1", "General"]);
    }

    #[test]
    fn parse_node_link_frame() {
        let data = b"\x01NMYNODE REMOTE ALIAS v1.0";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::NodeLink);
        assert_eq!(frame.fields, vec!["REMOTE", "ALIAS", "v1.0"]);
    }

    #[test]
    fn parse_node_unlink_frame() {
        let data = b"\x01QMYNODE REMOTE";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::NodeUnlink);
        assert_eq!(frame.fields, vec!["REMOTE"]);
    }

    #[test]
    fn an_unlink_in_linbpqs_form_names_the_node_then_its_alias() {
        let frame = Frame::parse(b"\x01QMYNODE REMOTE ALIAS").unwrap();
        assert_eq!(frame.frame_type, FrameType::NodeUnlink);
        assert_eq!(frame.fields, vec!["REMOTE", "ALIAS"]);
    }

    #[test]
    fn parse_keepalive_frame() {
        let data = b"\x01KMYNODE REMOTE v1.0";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Keepalive);
    }

    #[test]
    fn parse_poll_frame() {
        let data = b"\x01PMYNODE REMOTE";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Poll);
    }

    #[test]
    fn parse_poll_resp_frame() {
        let data = b"\x01RMYNODE REMOTE";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::PollResp);
    }

    #[test]
    fn parse_user_info_frame() {
        let data = b"\x01IMYNODE USER1 John Sydney";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::UserInfo);
    }

    #[test]
    fn encode_roundtrip_all_types() {
        let frames = vec![
            frame_join(&id("N1"), &id("U1"), "Name", "QTH"),
            frame_leave(&id("N1"), &id("U1"), "Name", "QTH"),
            frame_data(&id("N1"), &id("U1"), "hello"),
            frame_send(&id("N1"), &id("FROM"), &id("TO"), "msg"),
            frame_topic(&id("N1"), &id("U1"), "General"),
            frame_node_link(
                &id("N1"),
                &id("N2"),
                Some(&netrom::Alias::parse("ALIAS").unwrap()),
                "v1.0",
            ),
            frame_node_unlink(&id("N1"), &id("N2"), Some(&netrom::Alias::parse("ALIAS").unwrap())),
            frame_keepalive(&id("N1"), &id("N2"), "v1.0"),
            frame_poll_resp(&id("N1"), &id("N2")),
            frame_user_info(&id("N1"), &id("U1"), "Name", "QTH"),
        ];

        for original in &frames {
            let encoded = original.encode();
            // Strip trailing \r for parsing (parser handles it)
            let parsed = Frame::parse(&encoded[..encoded.len() - 1]).unwrap();
            assert_eq!(parsed.frame_type, original.frame_type);
            assert_eq!(parsed.node, original.node);
            assert_eq!(parsed.fields, original.fields);
        }
    }

    #[test]
    fn reject_too_short() {
        assert!(Frame::parse(b"").is_none());
        assert!(Frame::parse(b"\x01").is_none());
        assert!(Frame::parse(b"\x01J").is_none());
    }

    #[test]
    fn reject_bad_format_byte() {
        assert!(Frame::parse(b"\x02JNODE").is_none());
    }

    #[test]
    fn reject_unknown_type() {
        assert!(Frame::parse(b"\x01ZNODE").is_none());
    }

    #[test]
    fn a_frame_is_written_as_linbpq_writes_it() {
        assert_eq!(
            frame_join(&id("N7LEM"), &id("W1AW"), "Hiram", "CT").encode(),
            b"\x01JN7LEM W1AW Hiram CT\r"
        );
    }

    #[test]
    fn a_frame_is_read_only_as_linbpq_writes_it() {
        assert_eq!(
            Frame::parse(b"\x01DN7LEM W1AW Hello there"),
            Some(frame_data(&id("N7LEM"), &id("W1AW"), "Hello there"))
        );
        assert_eq!(Frame::parse(b"\x01D N7LEM W1AW Hello there"), None);
    }
}
