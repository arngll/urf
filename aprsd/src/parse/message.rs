// SPDX-License-Identifier: ISC

//! APRS message parsing.
//!
//! Format: `:ADDRESSEE:message text{msgno`
//! ACK:    `:ADDRESSEE:ackmsgno`
//! REJ:    `:ADDRESSEE:rejmsgno`

use bstr::{BString, ByteSlice};

use crate::error::Error;
use crate::types::{Message, Payload};

const LONGEST_NUMBER: usize = 5;

/// Parse an APRS message payload (after the initial `:` data type byte).
///
/// The payload is `ADDRESSEE:text{msgno`, where ADDRESSEE is 9 characters,
/// padded with spaces.
pub fn parse_message(data: &[u8]) -> Result<Payload, Error> {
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
    let text = &data[colon_pos + 1..];

    if addressee.is_empty() {
        return Err(Error::InvalidMessage("empty addressee"));
    }

    // Check for ACK/REJ
    if let Some(msg_no) = answered(text, "ack") {
        return Ok(Payload::MessageAck { addressee, msg_no: msg_no.to_string() });
    }
    if let Some(msg_no) = answered(text, "rej") {
        return Ok(Payload::MessageRej { addressee, msg_no: msg_no.to_string() });
    }

    // Split text from message number at `{`
    let (text, identifier) = match text.rsplit_once_str("{") {
        Some((before, after)) => match identifier_in(after) {
            Some(identifier) => (before, Some(identifier)),
            None => (text, None),
        },
        None => (text, None),
    };
    // Reply-ack extension, in `{XX}YY` format: the part before `}` is
    // the message number, and the part after is a piggybacked ack for a
    // previously received message.
    let reply_ack = identifier
        .and_then(|identifier| identifier.split_once('}'))
        .map(|(_, reply_ack)| reply_ack.to_string())
        .filter(|reply_ack| !reply_ack.is_empty());

    Ok(Payload::Message(Message {
        addressee,
        text: BString::from(text),
        identifier: identifier.map(str::to_string),
        reply_ack,
    }))
}

fn identifier_in(after_the_brace: &[u8]) -> Option<&str> {
    let text = str::from_utf8(after_the_brace).ok()?.trim_end();
    is_identifier(text).then_some(text)
}

fn is_identifier(text: &str) -> bool {
    match text.split_once('}') {
        Some((number, reply_ack)) => {
            is_number(number) && (reply_ack.is_empty() || is_number(reply_ack))
        }
        None => is_number(text),
    }
}

fn is_number(text: &str) -> bool {
    (1..=LONGEST_NUMBER).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn answered<'a>(text: &'a [u8], answer: &str) -> Option<&'a str> {
    let after = str::from_utf8(text.strip_prefix(answer.as_bytes())?).ok()?.trim_end();
    let number = after.split_once('}').map_or(after, |(number, _)| number);
    is_number(number).then_some(number)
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
                assert_eq!(msg.identifier, Some("123".to_string()));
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
                assert_eq!(msg.identifier, None);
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
                assert_eq!(msg.identifier, Some("123}45".to_string()));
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
                assert_eq!(msg.identifier, Some("123}".to_string()));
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

    fn text(data: &[u8]) -> Option<BString> {
        match parse_message(data) {
            Ok(Payload::Message(message)) => Some(message.text),
            _ => None,
        }
    }

    #[test]
    fn the_text_of_a_message_is_the_octets_that_were_sent() {
        let Ok(Payload::Message(message)) = parse_message(b"W1AW     :caf\xe9 \xfcber{12") else {
            panic!("expected a message");
        };
        assert_eq!(message.text.as_bytes(), b"caf\xe9 \xfcber");
        assert_eq!(message.identifier.as_deref(), Some("12"));
    }

    #[test]
    fn text_that_only_starts_with_ack_or_rej_is_a_message() {
        assert_eq!(text(b"W1AW     :acknowledged"), Some("acknowledged".into()));
        assert_eq!(text(b"W1AW     :rejoin the net"), Some("rejoin the net".into()));
        assert_eq!(text(b"W1AW     :ack"), Some("ack".into()));
        assert_eq!(text(b"W1AW     :ack 12"), Some("ack 12".into()));
    }

    #[test]
    fn the_number_of_an_ack_is_read_without_its_reply_ack_or_line_end() {
        for data in [&b"W1AW     :ack12}34"[..], b"W1AW     :ack12}", b"W1AW     :ack12\r"] {
            assert_eq!(
                parse_message(data).ok(),
                Some(Payload::MessageAck { addressee: "W1AW".to_owned(), msg_no: "12".to_owned() })
            );
        }
    }

    fn numbered(data: &[u8]) -> Option<(BString, Option<String>)> {
        match parse_message(data) {
            Ok(Payload::Message(message)) => Some((message.text, message.identifier)),
            _ => None,
        }
    }

    #[test]
    fn a_brace_not_followed_by_a_message_number_is_part_of_the_text() {
        for said in
            ["see {the manual", "hello{", "hello{123456", "hello{1-2", "hello{}12", "a {b} c"]
        {
            let data = format!("W1AW     :{said}");
            assert_eq!(numbered(data.as_bytes()), Some((said.into(), None)));
        }
        assert_eq!(
            numbered(b"W1AW     :a {b} c{12a \r"),
            Some(("a {b} c".into(), Some("12a".to_owned())))
        );
    }

    #[test]
    fn test_parse_message_too_short() {
        assert!(parse_message(b"short").is_err());
    }
}

#[cfg(test)]
mod properties;
