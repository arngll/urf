// SPDX-License-Identifier: MIT

use jiff::Timestamp;

use crate::types::message;
use crate::types::station;

pub(crate) fn address(call: &str, node_id: &station::Id) -> String {
    format!("{}@{}", call.to_ascii_lowercase(), node_id.to_string().to_ascii_lowercase())
}

pub(crate) fn message_id(id: message::Id, node_id: &station::Id) -> String {
    format!("<{id}@{}>", node_id.to_string().to_ascii_lowercase())
}

pub(crate) fn date(at: Timestamp) -> String {
    at.to_zoned(jiff::tz::TimeZone::UTC).strftime("%a, %d %b %Y %H:%M:%S +0000").to_string()
}

pub(crate) fn headers(header: &message::Header, node_id: &station::Id) -> String {
    format!(
        "From: {}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: {}\r\n",
        address(&header.from, node_id),
        address(&header.to, node_id),
        header.subject,
        date(header.created),
        message_id(header.id, node_id),
    )
}

pub(crate) fn render(header: &message::Header, body: &str, node_id: &station::Id) -> String {
    format!("{}\r\n{body}", headers(header, node_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> station::Id {
        station::Id::parse("N7LEM-1").unwrap()
    }

    fn header() -> message::Header {
        message::Header {
            id: message::Id(42),
            msg_type: message::Type::Personal,
            from: "VK2DOT".into(),
            to: "W1AW".into(),
            at: String::new(),
            bid: String::new(),
            subject: "Test subject".into(),
            body_length: 11,
            created: Timestamp::from_second(1_700_000_000).unwrap(),
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
    }

    #[test]
    fn an_address_is_the_call_at_the_node_in_lowercase() {
        assert_eq!(address("VK2DOT", &node()), "vk2dot@n7lem-1");
    }

    #[test]
    fn a_message_id_is_the_number_at_the_node() {
        assert_eq!(message_id(message::Id(42), &node()), "<42@n7lem-1>");
    }

    #[test]
    fn a_date_is_rfc_5322_in_utc() {
        assert_eq!(date(Timestamp::UNIX_EPOCH), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(
            date(Timestamp::from_second(1_709_164_800).unwrap()),
            "Thu, 29 Feb 2024 00:00:00 +0000"
        );
    }

    #[test]
    fn a_message_renders_as_headers_a_blank_line_and_the_body() {
        assert_eq!(
            render(&header(), "Hello world", &node()),
            "From: vk2dot@n7lem-1\r\n\
             To: w1aw@n7lem-1\r\n\
             Subject: Test subject\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <42@n7lem-1>\r\n\
             \r\n\
             Hello world"
        );
    }
}
