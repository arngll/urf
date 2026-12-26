// SPDX-License-Identifier: ISC

//! NNTP article formatting — converts BBS messages to RFC 3977 articles.

use super::session::Listing;
use internet_utils::rfc822;
use urf::station;
use urf_mail::message;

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
        rfc822::subject(header.subject.as_str()),
        rfc822::date(header.created),
        rfc822::message_id(header.id, node_id),
        body_line_count(header.body_length),
    )
}

/// Format an XOVER line for a message.
///
/// TAB-separated: article_num, subject, from, date, message-id, references, bytes, lines.
pub(crate) fn format_xover_line(
    number: &str,
    header: &message::Header,
    group_name: &str,
    node_id: &station::Id,
) -> String {
    let headers = format_headers(header, group_name, node_id);
    let fields = ["Subject", "From", "Date", "Message-ID", "References"]
        .map(|name| rfc822::field_value(&headers, name));
    format!(
        "{number}\t{}\t{}\t{}",
        fields.join("\t"),
        header.body_length,
        body_line_count(header.body_length),
    )
}

pub(crate) fn format_listing_line(
    number: &str,
    header: &message::Header,
    group_name: &str,
    node_id: &station::Id,
    listing: &Listing,
) -> String {
    match listing {
        Listing::Numbers => number.to_owned(),
        Listing::Over | Listing::Xover => format_xover_line(number, header, group_name, node_id),
        Listing::Hdr(name) | Listing::Xhdr(name) => {
            format!("{number} {}", format_field(header, group_name, node_id, name))
        }
    }
}

fn format_field(
    header: &message::Header,
    group_name: &str,
    node_id: &station::Id,
    name: &str,
) -> String {
    match name.to_ascii_lowercase().as_str() {
        ":bytes" => header.body_length.to_string(),
        ":lines" => body_line_count(header.body_length).to_string(),
        _ => rfc822::field_value(&format_headers(header, group_name, node_id), name),
    }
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
        urf_mail::message::testing::header(
            id.0,
            message::Type::Bulletin,
            "N7LEM",
            category,
            "Weather Report",
            jiff::Timestamp::from_second(1_700_000_000).unwrap(),
        )
    }

    #[test]
    fn an_article_names_its_group_and_its_message_id() {
        let header = make_header(message::Id(42), "WX");
        assert_eq!(
            Article::new(&header, "bbs.wx", &node("N7LEM"), b"Rain\nWind").headers(),
            "From: <n7lem@n7lem>\r\n\
             Newsgroups: bbs.wx\r\n\
             Subject: Weather Report\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <42@n7lem>\r\n\
             Lines: 2\r\n"
        );
    }

    #[test]
    fn an_overview_line_is_tab_separated() {
        let header = make_header(message::Id(42), "WX");
        assert_eq!(
            Article::new(&header, "bbs.wx", &node("N7LEM"), b"Rain\nWind").overview_line("42"),
            "42\tWeather Report\t<n7lem@n7lem>\tTue, 14 Nov 2023 22:13:20 +0000\t\
             <42@n7lem>\t\t153\t2"
        );
    }

    #[test]
    fn an_article_counts_the_line_break_after_its_last_line_whether_it_was_stored_or_not() {
        let header = make_header(message::Id(42), "WX");
        let bytes =
            |stored: &[u8]| Article::new(&header, "bbs.wx", &node("N7LEM"), stored).field(":bytes");
        assert_eq!(bytes(b"Rain\nWind"), "153");
        assert_eq!(bytes(b"Rain\nWind\n"), "153");
        assert_eq!(bytes(b""), "141");
    }
}
