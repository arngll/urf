// SPDX-License-Identifier: MIT

//! Wire protocol codec for the BPQ Chat system.
//!
//! Frame format: `\x01` + type byte + `NODE FIELD1 FIELD2...` + `\r`
//!
//! Uses the `^A` + type byte wire format.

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
    /// Node unlinked — `^AQ node remote_node`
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

/// A parsed chat wire protocol frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_type: FrameType,
    pub node: String,
    pub fields: Vec<String>,
}

impl Frame {
    /// Parse a raw frame from wire data.
    ///
    /// Expected format: `\x01` + type byte + ` NODE FIELD1 FIELD2...`
    /// The trailing `\r` should already be stripped.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 3 {
            return None;
        }
        if data[0] != FORMAT {
            return None;
        }
        let frame_type = FrameType::from_repr(data[1])?;

        // Rest is space-delimited fields (skip the leading space if present)
        let rest = &data[2..];
        let text = std::str::from_utf8(rest).ok()?;
        let text = text.trim_end_matches('\r').trim_start();

        let mut parts = text.splitn(2, ' ');
        let node = parts.next()?.to_string();
        if node.is_empty() {
            return None;
        }

        let fields = match parts.next() {
            Some(rest) => {
                // For Data/Send frames, we only split on the first few spaces
                // to preserve message text. But for the wire format, we store
                // all remaining fields as-is and let the caller split further.
                rest.split(' ').map(std::string::ToString::to_string).collect()
            }
            None => Vec::new(),
        };

        Some(Frame { frame_type, node, fields })
    }

    /// Encode this frame to wire format (without trailing \r).
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(FORMAT);
        out.push(u8::from(self.frame_type));
        out.push(b' ');
        out.extend_from_slice(self.node.as_bytes());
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
pub enum LinkMessage {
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

impl LinkMessage {
    /// Encode this message to wire format (with trailing `\r`).
    pub(crate) fn encode(&self) -> Vec<u8> {
        match self {
            LinkMessage::Frame(frame) => frame.encode(),
            LinkMessage::Handshake(text) => {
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
        // Handshake lines: *RTL, OK
        if data.starts_with(b"*RTL") {
            return Some(LinkMessage::Handshake("*RTL".to_string()));
        }
        if data.starts_with(b"OK") {
            return Some(LinkMessage::Handshake("OK".to_string()));
        }
        // Control frame (^A prefix)
        if let Some(frame) = Frame::parse(data) {
            return Some(LinkMessage::Frame(frame));
        }
        // Unknown — treat as handshake text
        let text = String::from_utf8_lossy(data).into_owned();
        Some(LinkMessage::Handshake(text))
    }
}

/// Build a Join frame.
pub(crate) fn frame_join(node: &str, user: &str, name: &str, qth: &str) -> Frame {
    Frame {
        frame_type: FrameType::Join,
        node: node.to_string(),
        fields: vec![user.to_string(), name.to_string(), qth.to_string()],
    }
}

/// Build a Leave frame.
pub(crate) fn frame_leave(node: &str, user: &str, name: &str, qth: &str) -> Frame {
    Frame {
        frame_type: FrameType::Leave,
        node: node.to_string(),
        fields: vec![user.to_string(), name.to_string(), qth.to_string()],
    }
}

/// Build a Data (chat message) frame.
pub(crate) fn frame_data(node: &str, user: &str, text: &str) -> Frame {
    Frame {
        frame_type: FrameType::Data,
        node: node.to_string(),
        fields: vec![user.to_string(), text.to_string()],
    }
}

/// Build a Send (private message) frame.
pub(crate) fn frame_send(node: &str, from: &str, to: &str, text: &str) -> Frame {
    Frame {
        frame_type: FrameType::Send,
        node: node.to_string(),
        fields: vec![from.to_string(), to.to_string(), text.to_string()],
    }
}

/// Build a Topic change frame.
pub(crate) fn frame_topic(node: &str, user: &str, topic: &str) -> Frame {
    Frame {
        frame_type: FrameType::Topic,
        node: node.to_string(),
        fields: vec![user.to_string(), topic.to_string()],
    }
}

/// Build a NodeLink frame.
pub(crate) fn frame_node_link(node: &str, remote: &str, alias: &str, version: &str) -> Frame {
    let mut fields = vec![remote.to_string(), alias.to_string()];
    if !version.is_empty() {
        fields.push(version.to_string());
    }
    Frame { frame_type: FrameType::NodeLink, node: node.to_string(), fields }
}

/// Build a NodeUnlink frame.
pub(crate) fn frame_node_unlink(node: &str, remote: &str) -> Frame {
    Frame {
        frame_type: FrameType::NodeUnlink,
        node: node.to_string(),
        fields: vec![remote.to_string()],
    }
}

/// Build a Keepalive frame.
pub(crate) fn frame_keepalive(node: &str, remote: &str, version: &str) -> Frame {
    Frame {
        frame_type: FrameType::Keepalive,
        node: node.to_string(),
        fields: vec![remote.to_string(), version.to_string()],
    }
}

/// Build a Poll frame.
pub fn frame_poll(node: &str, remote: &str) -> Frame {
    Frame { frame_type: FrameType::Poll, node: node.to_string(), fields: vec![remote.to_string()] }
}

/// Build a PollResp frame.
pub(crate) fn frame_poll_resp(node: &str, remote: &str) -> Frame {
    Frame {
        frame_type: FrameType::PollResp,
        node: node.to_string(),
        fields: vec![remote.to_string()],
    }
}

/// Build a UserInfo frame.
pub fn frame_user_info(node: &str, user: &str, name: &str, qth: &str) -> Frame {
    Frame {
        frame_type: FrameType::UserInfo,
        node: node.to_string(),
        fields: vec![user.to_string(), name.to_string(), qth.to_string()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_join_frame() {
        let data = b"\x01J MYNODE USER1 John Sydney";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Join);
        assert_eq!(frame.node, "MYNODE");
        assert_eq!(frame.fields, vec!["USER1", "John", "Sydney"]);
    }

    #[test]
    fn parse_leave_frame() {
        let data = b"\x01L MYNODE USER1 John Sydney";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Leave);
        assert_eq!(frame.node, "MYNODE");
    }

    #[test]
    fn parse_data_frame() {
        let data = b"\x01D MYNODE USER1 Hello world!";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Data);
        assert_eq!(frame.node, "MYNODE");
        assert_eq!(frame.fields, vec!["USER1", "Hello", "world!"]);
    }

    #[test]
    fn parse_send_frame() {
        let data = b"\x01S MYNODE FROM TO message text";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Send);
        assert_eq!(frame.fields[0], "FROM");
        assert_eq!(frame.fields[1], "TO");
    }

    #[test]
    fn parse_topic_frame() {
        let data = b"\x01T MYNODE USER1 General";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Topic);
        assert_eq!(frame.fields, vec!["USER1", "General"]);
    }

    #[test]
    fn parse_node_link_frame() {
        let data = b"\x01N MYNODE REMOTE ALIAS v1.0";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::NodeLink);
        assert_eq!(frame.fields, vec!["REMOTE", "ALIAS", "v1.0"]);
    }

    #[test]
    fn parse_node_unlink_frame() {
        let data = b"\x01Q MYNODE REMOTE";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::NodeUnlink);
        assert_eq!(frame.fields, vec!["REMOTE"]);
    }

    #[test]
    fn parse_keepalive_frame() {
        let data = b"\x01K MYNODE REMOTE v1.0";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Keepalive);
    }

    #[test]
    fn parse_poll_frame() {
        let data = b"\x01P MYNODE REMOTE";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::Poll);
    }

    #[test]
    fn parse_poll_resp_frame() {
        let data = b"\x01R MYNODE REMOTE";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::PollResp);
    }

    #[test]
    fn parse_user_info_frame() {
        let data = b"\x01I MYNODE USER1 John Sydney";
        let frame = Frame::parse(data).unwrap();
        assert_eq!(frame.frame_type, FrameType::UserInfo);
    }

    #[test]
    fn encode_roundtrip_all_types() {
        let frames = vec![
            frame_join("N1", "U1", "Name", "QTH"),
            frame_leave("N1", "U1", "Name", "QTH"),
            frame_data("N1", "U1", "hello"),
            frame_send("N1", "FROM", "TO", "msg"),
            frame_topic("N1", "U1", "General"),
            frame_node_link("N1", "N2", "ALIAS", "v1.0"),
            frame_node_unlink("N1", "N2"),
            frame_keepalive("N1", "N2", "v1.0"),
            frame_poll("N1", "N2"),
            frame_poll_resp("N1", "N2"),
            frame_user_info("N1", "U1", "Name", "QTH"),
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
        assert!(Frame::parse(b"\x02J NODE").is_none());
    }

    #[test]
    fn reject_unknown_type() {
        assert!(Frame::parse(b"\x01Z NODE").is_none());
    }
}
