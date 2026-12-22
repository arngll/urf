// SPDX-License-Identifier: ISC

//! APRS message parsing.
//!
//! Format: `:ADDRESSEE:message text{msgno`
//! ACK:    `:ADDRESSEE:ackmsgno`
//! REJ:    `:ADDRESSEE:rejmsgno`

use crate::error::Error;
use crate::types::{Message, Payload};

/// Parse an APRS message payload (after the initial `:` data type byte).
///
/// The payload is `ADDRESSEE:text{msgno`, where ADDRESSEE is 9 characters,
/// padded with spaces.
pub fn parse_message(data: &[u8]) -> Result<Payload, Error> {
    // The addressee field is 9 characters, space-padded, followed by ':'
    if data.len() < 11 {
        return Err(Error::TooShort("message"));
    }

    // Find the colon that ends the addressee
    let colon_pos = data.iter().position(|&b| b == b':');
    let colon_pos = match colon_pos {
        Some(p) if p >= 1 => p,
        _ => return Err(Error::InvalidMessage("missing addressee separator")),
    };

    let addressee = String::from_utf8_lossy(&data[..colon_pos]).trim().to_string();
    let text_part = &data[colon_pos + 1..];

    if addressee.is_empty() {
        return Err(Error::InvalidMessage("empty addressee"));
    }

    let text = String::from_utf8_lossy(text_part).to_string();

    // Check for ACK/REJ
    if let Some(rest) = text.strip_prefix("ack") {
        return Ok(Payload::MessageAck { addressee, msg_no: rest.to_string() });
    }
    if let Some(rest) = text.strip_prefix("rej") {
        return Ok(Payload::MessageRej { addressee, msg_no: rest.to_string() });
    }

    // Split text from message number at `{`
    let (msg_text, msg_no, reply_ack) = if let Some(brace_pos) = text.rfind('{') {
        let t = &text[..brace_pos];
        let raw_seq = &text[brace_pos + 1..];
        // Reply-ack extension, in `{XX}YY` format: the part before `}` is
        // the message number, and the part after is a piggybacked ack for a
        // previously received message.
        if let Some(close_pos) = raw_seq.find('}') {
            let msg_num = &raw_seq[..close_pos];
            let ack_num = &raw_seq[close_pos + 1..];
            (
                t.to_string(),
                Some(msg_num.to_string()),
                if ack_num.is_empty() { None } else { Some(ack_num.to_string()) },
            )
        } else {
            (t.to_string(), Some(raw_seq.to_string()), None)
        }
    } else {
        (text, None, None)
    };

    Ok(Payload::Message(Message { addressee, text: msg_text, msg_no, reply_ack }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_message_basic() {
        let data = b"W1AW     :Hello World{123";
        let result = parse_message(data).unwrap();
        match result {
            Payload::Message(msg) => {
                assert_eq!(msg.addressee, "W1AW");
                assert_eq!(msg.text, "Hello World");
                assert_eq!(msg.msg_no, Some("123".to_string()));
                assert_eq!(msg.reply_ack, None);
            }
            _ => panic!("Expected Message"),
        }
    }

    #[test]
    fn test_parse_message_no_seq() {
        let data = b"W1AW     :Testing";
        let result = parse_message(data).unwrap();
        match result {
            Payload::Message(msg) => {
                assert_eq!(msg.addressee, "W1AW");
                assert_eq!(msg.text, "Testing");
                assert_eq!(msg.msg_no, None);
                assert_eq!(msg.reply_ack, None);
            }
            _ => panic!("Expected Message"),
        }
    }

    #[test]
    fn test_parse_message_reply_ack() {
        // Reply-ack format: {XX}YY
        let data = b"W1AW     :Hello{123}45";
        let result = parse_message(data).unwrap();
        match result {
            Payload::Message(msg) => {
                assert_eq!(msg.addressee, "W1AW");
                assert_eq!(msg.text, "Hello");
                assert_eq!(msg.msg_no, Some("123".to_string()));
                assert_eq!(msg.reply_ack, Some("45".to_string()));
            }
            _ => panic!("Expected Message"),
        }
    }

    #[test]
    fn test_parse_message_reply_ack_empty() {
        // {XX} with nothing after the closing brace
        let data = b"W1AW     :Hello{123}";
        let result = parse_message(data).unwrap();
        match result {
            Payload::Message(msg) => {
                assert_eq!(msg.msg_no, Some("123".to_string()));
                assert_eq!(msg.reply_ack, None);
            }
            _ => panic!("Expected Message"),
        }
    }

    #[test]
    fn test_parse_ack() {
        let data = b"W1AW     :ack123";
        let result = parse_message(data).unwrap();
        match result {
            Payload::MessageAck { addressee, msg_no } => {
                assert_eq!(addressee, "W1AW");
                assert_eq!(msg_no, "123");
            }
            _ => panic!("Expected MessageAck"),
        }
    }

    #[test]
    fn test_parse_rej() {
        let data = b"W1AW     :rej456";
        let result = parse_message(data).unwrap();
        match result {
            Payload::MessageRej { addressee, msg_no } => {
                assert_eq!(addressee, "W1AW");
                assert_eq!(msg_no, "456");
            }
            _ => panic!("Expected MessageRej"),
        }
    }

    #[test]
    fn test_parse_message_too_short() {
        assert!(parse_message(b"short").is_err());
    }
}
