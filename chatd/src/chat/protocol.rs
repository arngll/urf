// SPDX-License-Identifier: ISC

//! Wire protocol codec for the BPQ Chat system.
//!
//! Frame format: `\x01` (`^A`) + type byte + `NODE FIELD1 FIELD2...` + `\r`

use bstr::{BString, ByteSlice};
use urf::netrom;
use urf::station;
use urf_mail::octets;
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
pub enum FrameType {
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
    fn parse_fields(self, text: &[u8]) -> Vec<BString> {
        let count = match self {
            Self::Join | Self::Leave | Self::NodeLink | Self::Send | Self::UserInfo => 3,
            Self::Data | Self::Topic | Self::Keepalive | Self::NodeUnlink => 2,
            Self::Poll | Self::PollResp => 1,
        };
        text.splitn(count, |octet| *octet == b' ').map(BString::from).collect()
    }
}

/// A parsed chat wire protocol frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_type: FrameType,
    pub node: station::Id,
    pub fields: Vec<BString>,
}

impl Frame {
    /// Parse a raw frame from wire data.
    ///
    /// Expected format: `\x01` + type byte + `NODE FIELD1 FIELD2...`
    /// The trailing `\r` should already be stripped.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let mut input = data;
        let frame_type = preceded(FORMAT, byte::<_, ContextError>.verify_map(FrameType::from_repr))
            .parse_next(&mut input)
            .ok()?;
        let mut input = input.trim_end_with(|c| c == '\r');
        let (node, fields): (&[u8], Option<&[u8]>) =
            (take_till::<_, _, ContextError>(1.., b' '), opt(preceded(b' ', rest)))
                .parse_next(&mut input)
                .ok()?;
        let fields = fields.map(|fields| frame_type.parse_fields(fields));
        let node = octets::parse::<station::Id>(node)?;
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
            out.extend_from_slice(field);
        }
        out.push(b'\r');
        out
    }
}

/// A structured message on a chat link (either direction).
///
/// Link messages are encoded to and decoded from the `\r`-delimited wire
/// format in the link task, not in the chat server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkMessage {
    /// A structured chat protocol frame.
    Frame(Frame),
    /// Handshake text (`*RTL`, `OK`, or connect-script lines).
    /// Sent on the wire as `{text}\r`.
    Handshake(BString),
}

impl From<&Frame> for LinkMessage {
    fn from(frame: &Frame) -> Self {
        Self::Frame(frame.clone())
    }
}

impl From<&str> for LinkMessage {
    fn from(text: &str) -> Self {
        Self::Handshake(text.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outbound {
    Message(LinkMessage),
    Close(Ending),
    Linked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Refused,
    Looped,
}

impl LinkMessage {
    /// Encode this message to wire format (with trailing `\r`).
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Frame(frame) => frame.encode(),
            Self::Handshake(text) => {
                let mut out = Vec::with_capacity(text.len() + 1);
                out.extend_from_slice(text);
                out.push(b'\r');
                out
            }
        }
    }

    /// Parse a single `\r`-delimited line (with trailing `\r` already stripped).
    ///
    /// Returns `None` for empty lines.
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.is_empty() {
            return None;
        }
        Some(Frame::parse(data).map_or_else(|| Self::Handshake(data.into()), LinkMessage::Frame))
    }
}

/// Build a Join frame.
pub fn frame_join(
    node: &station::Id,
    user: &station::Id,
    name: impl AsRef<[u8]>,
    qth: impl AsRef<[u8]>,
) -> Frame {
    Frame {
        frame_type: FrameType::Join,
        node: *node,
        fields: vec![user.to_string().into(), name.as_ref().into(), qth.as_ref().into()],
    }
}

/// Build a Leave frame.
pub fn frame_leave(
    node: &station::Id,
    user: &station::Id,
    name: impl AsRef<[u8]>,
    qth: impl AsRef<[u8]>,
) -> Frame {
    Frame {
        frame_type: FrameType::Leave,
        node: *node,
        fields: vec![user.to_string().into(), name.as_ref().into(), qth.as_ref().into()],
    }
}

/// Build a Data (chat message) frame.
pub fn frame_data(node: &station::Id, user: &station::Id, text: impl AsRef<[u8]>) -> Frame {
    Frame {
        frame_type: FrameType::Data,
        node: *node,
        fields: vec![user.to_string().into(), text.as_ref().into()],
    }
}

/// Build a Send (private message) frame.
pub fn frame_send(
    node: &station::Id,
    from: &station::Id,
    to: &station::Id,
    text: impl AsRef<[u8]>,
) -> Frame {
    Frame {
        frame_type: FrameType::Send,
        node: *node,
        fields: vec![from.to_string().into(), to.to_string().into(), text.as_ref().into()],
    }
}

/// Build a Topic change frame.
pub fn frame_topic(node: &station::Id, user: &station::Id, topic: impl AsRef<[u8]>) -> Frame {
    Frame {
        frame_type: FrameType::Topic,
        node: *node,
        fields: vec![user.to_string().into(), topic.as_ref().into()],
    }
}

fn alias_field(alias: Option<&netrom::Alias>) -> BString {
    alias.map(ToString::to_string).unwrap_or_default().into()
}

/// Build a NodeLink frame.
pub fn frame_node_link(
    node: &station::Id,
    remote: &station::Id,
    alias: Option<&netrom::Alias>,
    version: impl AsRef<[u8]>,
) -> Frame {
    let version = version.as_ref();
    let mut fields = vec![remote.to_string().into(), alias_field(alias)];
    if !version.is_empty() {
        fields.push(version.into());
    }
    Frame { frame_type: FrameType::NodeLink, node: *node, fields }
}

/// Build a NodeUnlink frame.
pub fn frame_node_unlink(
    node: &station::Id,
    remote: &station::Id,
    alias: Option<&netrom::Alias>,
) -> Frame {
    let fields = vec![remote.to_string().into(), alias_field(alias)];
    Frame { frame_type: FrameType::NodeUnlink, node: *node, fields }
}

/// Build a Keepalive frame.
pub fn frame_keepalive(
    node: &station::Id,
    remote: &station::Id,
    version: impl AsRef<[u8]>,
) -> Frame {
    Frame {
        frame_type: FrameType::Keepalive,
        node: *node,
        fields: vec![remote.to_string().into(), version.as_ref().into()],
    }
}

/// Build a PollResp frame.
pub fn frame_poll_resp(node: &station::Id, remote: &station::Id) -> Frame {
    Frame { frame_type: FrameType::PollResp, node: *node, fields: vec![remote.to_string().into()] }
}

/// Build a UserInfo frame.
pub fn frame_user_info(
    node: &station::Id,
    user: &station::Id,
    name: impl AsRef<[u8]>,
    qth: impl AsRef<[u8]>,
) -> Frame {
    Frame {
        frame_type: FrameType::UserInfo,
        node: *node,
        fields: vec![user.to_string().into(), name.as_ref().into(), qth.as_ref().into()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod properties;

    fn id(text: &str) -> station::Id {
        text.parse().unwrap()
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
    fn a_frame_is_read_and_written_as_its_octets() {
        let wire = b"\x01DN7LEM W1AW Tr\xE8s bien\r";
        let frame = frame_data(&id("N7LEM"), &id("W1AW"), b"Tr\xE8s bien");
        assert_eq!(LinkMessage::parse(wire), Some(LinkMessage::Frame(frame.clone())));
        assert_eq!(frame.encode(), wire);
        let banner = b"[BPQChatServer Li\xE8ge]";
        assert_eq!(LinkMessage::parse(banner), Some(LinkMessage::Handshake(banner.into())));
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
