// SPDX-License-Identifier: ISC

//! NNTP article formatting — converts BBS messages to RFC 3977 articles.

use bstr::BString;
use internet_utils::rfc822;
use internet_utils::wire;
use urf_mail::message;

pub(crate) struct Article<'a> {
    header: &'a message::Header,
    group_name: &'a str,
    home: &'a rfc822::Station,
    body: Vec<u8>,
}

impl<'a> Article<'a> {
    pub(crate) fn new(
        header: &'a message::Header,
        group_name: &'a str,
        home: &'a rfc822::Station,
        stored_body: &[u8],
    ) -> Self {
        let mut body = wire::crlf(stored_body);
        let ends_the_article = header.attachments.is_empty();
        if ends_the_article && !body.is_empty() && !body.ends_with(b"\r\n") {
            body.extend_from_slice(b"\r\n");
        }
        Self { header, group_name, home, body }
    }

    /// Format article headers only.
    pub(crate) fn headers(&self) -> String {
        let Self { header, group_name, home, body } = self;
        format!(
            "{}\
             Newsgroups: {}\r\n\
             {}\
             Date: {}\r\n\
             Message-ID: {}\r\n\
             Lines: {}\r\n\
             {}",
            rfc822::from(&header.from, &home.id),
            group_name,
            rfc822::subject(&header.subject, &home.charset),
            rfc822::date(header.created),
            rfc822::message_id(header.id, &home.id),
            self.lines(),
            rfc822::content_fields(header, body, home),
        )
    }

    pub(crate) fn text(&self, files: &[Vec<u8>]) -> BString {
        rfc822::text(self.header, &self.body, files, self.home)
    }

    /// Format an XOVER line for a message.
    ///
    /// TAB-separated: article_num, subject, from, date, message-id, references, bytes, lines.
    pub(crate) fn overview_line(&self, number: &str) -> String {
        let headers = self.headers();
        let fields = ["Subject", "From", "Date", "Message-ID", "References"]
            .map(|name| rfc822::field_value(&headers, name));
        format!("{number}\t{}\t{}\t{}", fields.join("\t"), self.size(), self.lines())
    }

    pub(crate) fn field(&self, name: &str) -> String {
        match name.to_ascii_lowercase().as_str() {
            ":bytes" => self.size().to_string(),
            ":lines" => self.lines().to_string(),
            _ => rfc822::field_value(&self.headers(), name),
        }
    }

    fn size(&self) -> usize {
        rfc822::size_with_fields(&self.headers(), self.header, &self.body, self.home)
    }

    fn lines(&self) -> usize {
        rfc822::lines(self.header, &self.body, self.home)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> rfc822::Station {
        rfc822::Station {
            id: "N7LEM".parse().unwrap(),
            charset: urf_mail::charset::Charset::default(),
        }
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
            Article::new(&header, "bbs.wx", &home(), b"Rain\nWind").headers(),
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
            Article::new(&header, "bbs.wx", &home(), b"Rain\nWind").overview_line("42"),
            "42\tWeather Report\t<n7lem@n7lem>\tTue, 14 Nov 2023 22:13:20 +0000\t\
             <42@n7lem>\t\t153\t2"
        );
    }

    #[test]
    fn an_article_counts_the_line_break_after_its_last_line_whether_it_was_stored_or_not() {
        let header = make_header(message::Id(42), "WX");
        let bytes =
            |stored: &[u8]| Article::new(&header, "bbs.wx", &home(), stored).field(":bytes");
        assert_eq!(bytes(b"Rain\nWind"), "153");
        assert_eq!(bytes(b"Rain\nWind\n"), "153");
        assert_eq!(bytes(b""), "141");
    }
}
