// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! NNTP article formatting — converts BBS messages to RFC 3977 articles.

use crate::types::message;
use jiff::Timestamp;

/// Format a complete article (headers + body) for NNTP.
///
/// Returns (header_text, body_text) pair.
pub fn format_article(
    header: &message::Header,
    body: &str,
    group_name: &str,
    article_num: usize,
    node_id: &str,
) -> (String, String) {
    let hdrs = format_headers(header, group_name, article_num, node_id);
    (hdrs, body.to_string())
}

/// Format article headers only.
pub fn format_headers(
    header: &message::Header,
    group_name: &str,
    _article_num: usize,
    node_id: &str,
) -> String {
    let date = format_date(header.created);
    let msg_id = format_message_id(header.id, node_id);

    format!(
        "From: {}@{}\r\n\
         Newsgroups: {}\r\n\
         Subject: {}\r\n\
         Date: {}\r\n\
         Message-ID: {}\r\n\
         Lines: {}\r\n",
        header.from.to_ascii_lowercase(),
        node_id.to_ascii_lowercase(),
        group_name,
        header.subject,
        date,
        msg_id,
        body_line_count(header.body_length),
    )
}

/// Format an XOVER line for a message.
///
/// TAB-separated: article_num, subject, from, date, message-id, references, bytes, lines.
pub fn format_xover_line(header: &message::Header, article_num: usize, node_id: &str) -> String {
    let date = format_date(header.created);
    let msg_id = format_message_id(header.id, node_id);
    let from = format!("{}@{}", header.from.to_ascii_lowercase(), node_id.to_ascii_lowercase());

    format!(
        "{}\t{}\t{}\t{}\t{}\t\t{}\t{}",
        article_num,
        header.subject,
        from,
        date,
        msg_id,
        header.body_length,
        body_line_count(header.body_length),
    )
}

/// Format a Message-ID from a BBS message ID and node call.
///
/// `format_message_id(42, "N7LEM")` → `"<42@n7lem>"`
pub fn format_message_id(id: message::Id, node_id: &str) -> String {
    format!("<{}@{}>", id, node_id.to_ascii_lowercase())
}

/// Format a `Timestamp` as an RFC 5322 date string.
///
/// Simplified format: "DD Mon YYYY HH:MM:SS +0000"
pub fn format_date(dt: Timestamp) -> String {
    dt.to_zoned(jiff::tz::TimeZone::UTC).strftime("%d %b %Y %H:%M:%S +0000").to_string()
}

fn body_line_count(body_length: usize) -> usize {
    // Estimate lines (assume ~60 chars per line)
    if body_length == 0 { 0 } else { (body_length / 60).max(1) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    fn make_header(id: message::Id, category: &str) -> message::Header {
        message::Header {
            id,
            msg_type: message::Type::Bulletin,
            from: "N7LEM".into(),
            to: category.into(),
            at: String::new(),
            bid: String::new(),
            subject: "Weather Report".into(),
            body_length: 120,
            created: ts(1_700_000_000), // 2023-11-14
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
    fn format_article_full() {
        let hdr = make_header(message::Id(42), "WX");
        let (headers, body) = format_article(&hdr, "Body text here", "bbs.wx", 1, "N7LEM");
        assert!(headers.contains("From: n7lem@n7lem"));
        assert!(headers.contains("Newsgroups: bbs.wx"));
        assert!(headers.contains("Subject: Weather Report"));
        assert!(headers.contains("Message-ID: <42@n7lem>"));
        assert_eq!(body, "Body text here");
    }

    #[test]
    fn format_headers_only() {
        let hdr = make_header(message::Id(10), "DX");
        let headers = format_headers(&hdr, "bbs.dx", 1, "TEST");
        assert!(headers.contains("From: n7lem@test"));
        assert!(headers.contains("Newsgroups: bbs.dx"));
        assert!(headers.contains("Message-ID: <10@test>"));
    }

    #[test]
    fn format_xover() {
        let hdr = make_header(message::Id(42), "WX");
        let line = format_xover_line(&hdr, 1, "N7LEM");
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts[0], "1"); // article num
        assert_eq!(parts[1], "Weather Report"); // subject
        assert!(parts[2].contains("n7lem")); // from
        assert!(parts[4].contains("<42@n7lem>")); // message-id
    }

    #[test]
    fn message_id_format() {
        assert_eq!(format_message_id(message::Id(42), "N7LEM"), "<42@n7lem>");
        assert_eq!(format_message_id(message::Id(1), "VK2DOT"), "<1@vk2dot>");
    }

    #[test]
    fn date_format() {
        let date = format_date(Timestamp::UNIX_EPOCH);
        assert!(date.contains("1970"));
        assert!(date.contains("Jan"));

        let date = format_date(ts(1_700_000_000));
        assert!(date.contains("2023"));
        assert!(date.contains("Nov"));
    }

    #[test]
    fn date_format_leap_year() {
        // 2024-02-29 (leap year)
        let date = format_date(ts(1_709_164_800));
        assert!(date.contains("2024"));
        assert!(date.contains("Feb"));
        assert!(date.contains("29"));
    }
}
