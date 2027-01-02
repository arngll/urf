// SPDX-License-Identifier: ISC

//! APRS message parsing.
//!
//! Format: `:ADDRESSEE:message text{msgno`
//! ACK:    `:ADDRESSEE:ackmsgno`
//! REJ:    `:ADDRESSEE:rejmsgno`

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
    let text_part = &data[colon_pos + 1..];

    if addressee.is_empty() {
        return Err(Error::InvalidMessage("empty addressee"));
    }

    let text = String::from_utf8_lossy(text_part).to_string();

    // Check for ACK/REJ
    if let Some(msg_no) = answered(&text, "ack") {
        return Ok(Payload::MessageAck { addressee, msg_no: msg_no.to_string() });
    }
    if let Some(msg_no) = answered(&text, "rej") {
        return Ok(Payload::MessageRej { addressee, msg_no: msg_no.to_string() });
    }

    // Split text from message number at `{`
    let (text, identifier) = match text.rsplit_once('{') {
        Some((before, after)) if is_identifier(after.trim_end()) => {
            (before, Some(after.trim_end()))
        }
        _ => (text.as_str(), None),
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
        text: text.to_string(),
        identifier: identifier.map(str::to_string),
        reply_ack,
    }))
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

fn answered<'a>(text: &'a str, answer: &str) -> Option<&'a str> {
    let after = text.strip_prefix(answer)?.trim_end();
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

    fn text(data: &[u8]) -> Option<String> {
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
        assert_eq!(text(b"W1AW     :acknowledged").as_deref(), Some("acknowledged"));
        assert_eq!(text(b"W1AW     :rejoin the net").as_deref(), Some("rejoin the net"));
        assert_eq!(text(b"W1AW     :ack").as_deref(), Some("ack"));
        assert_eq!(text(b"W1AW     :ack 12").as_deref(), Some("ack 12"));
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

    fn numbered(data: &[u8]) -> Option<(String, Option<String>)> {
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
            assert_eq!(numbered(data.as_bytes()), Some((said.to_owned(), None)));
        }
        assert_eq!(
            numbered(b"W1AW     :a {b} c{12a \r"),
            Some(("a {b} c".to_owned(), Some("12a".to_owned())))
        );
    }

    #[test]
    fn test_parse_message_too_short() {
        assert!(parse_message(b"short").is_err());
    }
}

#[cfg(test)]
mod properties;
