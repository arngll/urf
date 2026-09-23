// SPDX-License-Identifier: MIT

//! NNTP article formatting — converts BBS messages to RFC 3977 articles.

use crate::mail::rfc822;
use crate::types::message;
use crate::types::station;

/// Format article headers only.
pub(crate) fn format_headers(
    header: &message::Header,
    group_name: &str,
    node_id: &station::Id,
) -> String {
    format!(
        "{}\
         Newsgroups: {}\r\n\
         {}\
         Date: {}\r\n\
         Message-ID: {}\r\n\
         Lines: {}\r\n",
        rfc822::from(&header.from, node_id),
        group_name,
        rfc822::subject(&header.subject),
        rfc822::date(header.created),
        rfc822::message_id(header.id, node_id),
        body_line_count(header.body_length),
    )
}

fn one_line(text: &str) -> String {
    text.replace(['\r', '\n', '\t'], " ")
}

/// Format an XOVER line for a message.
///
/// TAB-separated: article_num, subject, from, date, message-id, references, bytes, lines.
pub(crate) fn format_xover_line(
    header: &message::Header,
    article_num: usize,
    node_id: &station::Id,
) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t\t{}\t{}",
        article_num,
        one_line(&header.subject),
        rfc822::address(&header.from, node_id),
        rfc822::date(header.created),
        rfc822::message_id(header.id, node_id),
        header.body_length,
        body_line_count(header.body_length),
    )
}

fn body_line_count(body_length: usize) -> usize {
    // Estimate lines (assume ~60 chars per line)
    if body_length == 0 { 0 } else { (body_length / 60).max(1) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(call: &str) -> station::Id {
        station::Id::parse(call).unwrap()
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
            created: jiff::Timestamp::from_second(1_700_000_000).unwrap(),
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            killed: false,
            held: false,
            delivered: false,
        }
    }

    #[test]
    fn an_article_names_its_group_and_its_message_id() {
        assert_eq!(
            format_headers(&make_header(message::Id(42), "WX"), "bbs.wx", &node("N7LEM")),
            "From: <n7lem@n7lem>\r\n\
             Newsgroups: bbs.wx\r\n\
             Subject: Weather Report\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <42@n7lem>\r\n\
             Lines: 2\r\n"
        );
    }

    #[test]
    fn an_xover_line_is_tab_separated() {
        assert_eq!(
            format_xover_line(&make_header(message::Id(42), "WX"), 1, &node("N7LEM")),
            "1\tWeather Report\tn7lem@n7lem\tTue, 14 Nov 2023 22:13:20 +0000\t<42@n7lem>\t\t120\t2"
        );
    }
}
