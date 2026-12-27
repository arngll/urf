// SPDX-License-Identifier: ISC

use std::borrow::Cow;

use encodify::base64::MIME;
use encodify::hex::PERCENT;
use jiff::Timestamp;
use mail_builder::headers::Header;
use mail_builder::headers::address::Address;
use mail_builder::headers::content_type::ContentType;
use mail_builder::headers::date::Date;
use mail_builder::headers::message_id::MessageId;
use mail_builder::headers::text::Text;
use mail_parser::MessageParser;
use mime_guess::Mime;
use winnow::combinator::terminated;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take_while;

use urf::station;
use urf_mail::{message, octets};

use crate::percent;

fn address(word: impl AsRef<[u8]>, node_id: &station::Id) -> String {
    format!("{}@{}", local_part_for(word), node_id.to_string().to_ascii_lowercase())
}

pub fn local_part_for(word: impl AsRef<[u8]>) -> String {
    const MARKS: &[u8] = b"!#$&'*+-/=?^_`{|}~.";
    let word = word.as_ref().to_ascii_lowercase();
    percent::encode(&word, |octet| octet.is_ascii_alphanumeric() || MARKS.contains(&octet))
}

pub fn addressee(local_part: &message::Recipient) -> Option<message::Recipient> {
    message::Recipient::new(percent::decode(local_part)?)
}

/// The part of an address before the @, without brackets or blanks: for
/// `<n7lem@bbs.local>` it is `n7lem`.
pub fn local_part(addr: &str) -> &str {
    let addr = addr.trim();
    let addr = addr.strip_prefix('<').unwrap_or(addr);
    let addr = addr.strip_suffix('>').unwrap_or(addr);
    addr.split_once('@').map_or(addr, |(local, _)| local).trim()
}

pub struct Content {
    pub message_id: Option<String>,
    pub subject: message::Subject,
    pub body: String,
    pub attachments: Vec<urf_mail::Attachment>,
}

impl Content {
    pub fn parse(raw: &(impl AsRef<[u8]> + ?Sized)) -> Self {
        let mut input = raw.as_ref();
        let field_name = take_while(1.., |c: u8| c.is_ascii_graphic() && c != b':');
        let header: Result<&[u8], ContextError> =
            terminated(field_name, b':').parse_next(&mut input);
        if header.is_err() {
            return Self::unparsed(raw);
        }
        MessageParser::default().parse(raw).map_or_else(|| Self::unparsed(raw), |m| Self::of(&m))
    }

    pub fn unparsed(raw: &(impl AsRef<[u8]> + ?Sized)) -> Self {
        Self {
            message_id: None,
            subject: message::Subject::default(),
            body: String::from_utf8_lossy(raw.as_ref()).replace("\r\n", "\n"),
            attachments: Vec::new(),
        }
    }

    pub fn of(message: &mail_parser::Message<'_>) -> Self {
        Self {
            message_id: message.message_id().map(str::to_owned),
            subject: message.subject().unwrap_or_default().into(),
            body: message
                .text_bodies()
                .map(|text| text.replace("\r\n", "\n"))
                .collect::<Vec<_>>()
                .join("\n"),
            attachments: message
                .root()
                .parts()
                .filter(|part| part.is_attachment() || part.in_text_body() && !part.is_text())
                .enumerate()
                .map(|(index, part)| attachment(index, part))
                .collect(),
        }
    }
}

fn attachment(index: usize, part: mail_parser::MessagePart<'_>) -> urf_mail::Attachment {
    let name = part.attachment_name().map_or_else(|| format!("attachment_{index}"), str::to_owned);
    let content_type = match part.content_type().and_then(|ct| Some((ct.ctype(), ct.subtype()?))) {
        Some((kind, sub)) => format!("{kind}/{sub}"),
        None => mime_guess::from_path(&name).first_or_octet_stream().to_string(),
    };
    urf_mail::Attachment::new(name.into(), content_type, part.decoded().into_owned())
}

/// The operator that an address names, if its local part is a callsign.
pub fn operator(addr: &str) -> Result<station::Callsign, station::Error> {
    local_part(addr).parse()
}

fn message_id_atom(id: message::Id, node_id: &station::Id) -> String {
    format!("{id}@{}", node_id.to_string().to_ascii_lowercase())
}

pub fn message_id(id: message::Id, node_id: &station::Id) -> String {
    format!("<{}>", message_id_atom(id, node_id))
}

pub fn parse_message_id(text: &str, node_id: &station::Id) -> Option<message::Id> {
    let (number, _) = text.strip_prefix('<')?.split_once('@')?;
    let id = message::Id(number.parse().ok()?);
    (message_id(id, node_id) == text).then_some(id)
}

fn field(name: &str, value: &impl Header) -> String {
    let mut out = format!("{name}: ").into_bytes();
    value.write_header(&mut out, name.len() + 2);
    String::from_utf8_lossy(&out).into_owned()
}

pub fn field_value(headers: &str, name: &str) -> String {
    let unfolded = headers.replace("\r\n ", " ").replace("\r\n\t", "\t");
    unfolded
        .lines()
        .filter_map(|line| line.split_once(": "))
        .find(|(field, _)| field.eq_ignore_ascii_case(name))
        .map_or_else(String::new, |(_, value)| one_line(value))
}

fn one_line(text: &str) -> String {
    text.replace(['\r', '\n', '\t'], " ")
}

pub fn subject(text: &str) -> String {
    field("Subject", &Text::new(text))
}

pub fn sender_address(from: &message::Originator, node_id: &station::Id) -> String {
    match from {
        message::Originator::Station(sender) => address(sender.as_bstr(), node_id),
        message::Originator::Email(address) => address.to_string(),
    }
}

pub fn from(originator: &message::Originator, node_id: &station::Id) -> String {
    field("From", &Address::new_address(None::<&str>, sender_address(originator, node_id)))
}

pub fn recipient_address(dst: &message::Destination, node_id: &station::Id) -> String {
    match dst {
        message::Destination::Station { to, .. } => address(to.as_bstr(), node_id),
        message::Destination::Email(address) => address.to_string(),
    }
}

fn to(dst: &message::Destination, node_id: &station::Id) -> String {
    field("To", &Address::new_address(None::<&str>, recipient_address(dst, node_id)))
}

pub fn date(at: Timestamp) -> String {
    Date::new(at.as_second()).to_rfc822()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Part {
    pub media_type: String,
    pub subtype: String,
    pub charset: Option<&'static str>,
    pub file_name: Option<String>,
    pub transfer_encoding: &'static str,
    pub size: usize,
    pub lines: usize,
}

impl Part {
    fn text(body: &str) -> Self {
        let (charset, transfer_encoding) =
            if body.is_ascii() { ("us-ascii", "7bit") } else { ("utf-8", "8bit") };
        Self {
            media_type: "text".to_owned(),
            subtype: "plain".to_owned(),
            charset: Some(charset),
            file_name: None,
            transfer_encoding,
            size: body.len(),
            lines: body.lines().count(),
        }
    }

    fn file(file: &message::Attachment) -> Self {
        const OCTETS_PER_LINE: usize = 57;
        let (media_type, subtype) = media_type(&file.content_type);
        Self {
            media_type,
            subtype,
            charset: None,
            file_name: Some(octets::lossy(&file.name)),
            transfer_encoding: "base64",
            size: MIME.encoded_len(file.size),
            lines: file.size.div_ceil(OCTETS_PER_LINE),
        }
    }

    pub fn fields(&self) -> String {
        let Self { media_type, subtype, transfer_encoding, .. } = self;
        let charset = self.charset.map(|name| format!("; charset={name}")).unwrap_or_default();
        let disposition = self.file_name.as_deref().map(|name| {
            let attachment = ContentType::new("attachment").attribute("filename", name);
            field("Content-Disposition", &attachment)
        });
        format!(
            "Content-Type: {media_type}/{subtype}{charset}\r\n\
             {}\
             Content-Transfer-Encoding: {transfer_encoding}\r\n",
            disposition.unwrap_or_default(),
        )
    }
}

fn media_type(stored: &str) -> (String, String) {
    let parsed = stored.parse::<Mime>().ok();
    parsed
        .as_ref()
        .filter(|mime| !matches!(mime.type_().as_str(), "message" | "multipart"))
        .and_then(|mime| mime.essence_str().split_once('/'))
        .map_or_else(
            || ("application".to_owned(), "octet-stream".to_owned()),
            |(media_type, subtype)| (media_type.to_owned(), subtype.to_owned()),
        )
}

pub fn extended_value(text: &str) -> String {
    format!("UTF-8''{}", PERCENT.encode(text))
}

pub fn parts(header: &message::Header, body: &str) -> Vec<Part> {
    std::iter::once(Part::text(body)).chain(header.attachments.iter().map(Part::file)).collect()
}

pub fn contents<'a>(body: &'a str, files: &'a [Vec<u8>]) -> impl Iterator<Item = Cow<'a, str>> {
    std::iter::once(Cow::from(body)).chain(files.iter().map(|file| MIME.encode(file).into()))
}

fn boundary(id: message::Id, node_id: &station::Id) -> String {
    format!("=_{id}_{}", node_id.to_string().to_ascii_lowercase())
}

pub fn content_fields(header: &message::Header, body: &str, node_id: &station::Id) -> String {
    const VERSION: &str = "MIME-Version: 1.0\r\n";
    let text = Part::text(body);
    if !header.attachments.is_empty() {
        let mixed =
            ContentType::new("multipart/mixed").attribute("boundary", boundary(header.id, node_id));
        return format!(
            "{VERSION}{}Content-Transfer-Encoding: {}\r\n",
            field("Content-Type", &mixed),
            text.transfer_encoding,
        );
    }
    if body.is_ascii() { String::new() } else { format!("{VERSION}{}", text.fields()) }
}

pub fn headers(header: &message::Header, body: &str, node_id: &station::Id) -> String {
    [
        from(&header.from, node_id),
        to(&header.dst, node_id),
        subject(&octets::lossy(&header.subject)),
        field("Date", &Date::new(header.created.as_second())),
        field("Message-ID", &MessageId::new(message_id_atom(header.id, node_id))),
        content_fields(header, body, node_id),
    ]
    .concat()
}

pub fn text(
    header: &message::Header,
    body: &str,
    files: &[Vec<u8>],
    node_id: &station::Id,
) -> String {
    if header.attachments.is_empty() {
        return body.to_owned();
    }
    let boundary = boundary(header.id, node_id);
    let mut text = String::new();
    for (part, content) in parts(header, body).iter().zip(contents(body, files)) {
        text += &format!("--{boundary}\r\n{}\r\n{content}\r\n", part.fields());
    }
    text + &format!("--{boundary}--\r\n")
}

pub fn render(
    header: &message::Header,
    body: &str,
    files: &[Vec<u8>],
    node_id: &station::Id,
) -> String {
    format!("{}\r\n{}", headers(header, body, node_id), text(header, body, files, node_id))
}

pub fn size(header: &message::Header, body: &str, node_id: &station::Id) -> usize {
    size_with_fields(&headers(header, body, node_id), header, body, node_id)
}

pub fn size_with_fields(
    fields: &str,
    header: &message::Header,
    body: &str,
    node_id: &station::Id,
) -> usize {
    let encoded: usize = header.attachments.iter().map(|file| Part::file(file).size).sum();
    let text = text_with_empty_files(header, body, node_id);
    fields.len() + "\r\n".len() + text.len() + encoded
}

pub fn lines(header: &message::Header, body: &str, node_id: &station::Id) -> usize {
    let encoded: usize = header.attachments.iter().map(|file| Part::file(file).lines).sum();
    text_with_empty_files(header, body, node_id).lines().count() + encoded
}

fn text_with_empty_files(header: &message::Header, body: &str, node_id: &station::Id) -> String {
    text(header, body, &vec![Vec::new(); header.attachments.len()], node_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_part_is_what_stands_before_the_at_sign() {
        assert_eq!(local_part("<N7LEM@bbs.local>"), "N7LEM");
        assert_eq!(local_part("n7lem@example.com"), "n7lem");
        assert_eq!(local_part("N7LEM"), "N7LEM");
        assert_eq!(local_part("<VK2DOT>"), "VK2DOT");
        assert_eq!(local_part("  w1aw@test  "), "w1aw");
        assert_eq!(local_part(""), "");
    }

    #[test]
    fn the_operator_is_the_local_part_as_a_callsign() {
        assert_eq!(operator("<n7lem@bbs.local>"), "N7LEM".parse::<station::Callsign>());
        assert_eq!(operator("sender@test.com"), "SENDER".parse::<station::Callsign>());
        assert_eq!(operator("<>"), Err(station::Error::Empty));
        assert_eq!(operator("a.b@x"), Err(station::Error::InvalidChar('.')));
    }

    fn node() -> station::Id {
        "N7LEM-1".parse().unwrap()
    }

    fn header() -> message::Header {
        let mut header = urf_mail::message::testing::header(
            42,
            message::Type::Personal,
            "VK2DOT",
            "W1AW",
            "Test subject",
            Timestamp::constant(1_700_000_000, 0),
        );
        header.body_length = 11;
        header
    }

    fn with_files(files: &[(&str, &str, usize)]) -> message::Header {
        let mut header = header();
        header.attachments = files
            .iter()
            .map(|&(name, content_type, size)| message::Attachment {
                name: name.into(),
                content_type: content_type.to_owned(),
                size,
            })
            .collect();
        header
    }

    #[test]
    fn a_message_with_an_attachment_renders_as_its_text_and_then_the_file() {
        let header = with_files(&[("map.bin", "application/octet-stream", 2)]);
        assert_eq!(
            render(&header, "Hello world", &[vec![1, 2]], &node()),
            "From: <vk2dot@n7lem-1>\r\n\
             To: <w1aw@n7lem-1>\r\n\
             Subject: Test subject\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <42@n7lem-1>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"=_42_n7lem-1\"\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             \r\n\
             --=_42_n7lem-1\r\n\
             Content-Type: text/plain; charset=us-ascii\r\n\
             Content-Transfer-Encoding: 7bit\r\n\
             \r\n\
             Hello world\r\n\
             --=_42_n7lem-1\r\n\
             Content-Type: application/octet-stream\r\n\
             Content-Disposition: attachment; filename=\"map.bin\"\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             AQI=\r\n\
             \r\n\
             --=_42_n7lem-1--\r\n"
        );
    }

    #[test]
    fn a_body_beyond_ascii_beside_an_attachment_is_declared_in_its_part_and_in_the_header() {
        let header = with_files(&[("map.bin", "application/octet-stream", 2)]);
        assert_eq!(
            content_fields(&header, "Grüße", &node()),
            "MIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"=_42_n7lem-1\"\r\n\
             Content-Transfer-Encoding: 8bit\r\n"
        );
        assert_eq!(
            parts(&header, "Grüße")[0].fields(),
            "Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: 8bit\r\n"
        );
    }

    #[test]
    fn a_file_name_beyond_ascii_is_written_as_rfc_2231_has_it() {
        let header = with_files(&[("Grüße, 1.txt", "text/plain", 2)]);
        assert_eq!(
            parts(&header, "")[1].fields(),
            "Content-Type: text/plain\r\n\
             Content-Disposition: attachment; filename*=UTF-8''Gr%C3%BC%C3%9Fe%2C%201.txt\r\n\
             Content-Transfer-Encoding: base64\r\n"
        );
        assert_eq!(extended_value("Grüße, 1.txt"), "UTF-8''Gr%C3%BC%C3%9Fe%2C%201.txt");
    }

    fn served_type(content_type: &str) -> String {
        let header = with_files(&[("a", content_type, 0)]);
        let part = &parts(&header, "")[1];
        format!("{}/{}", part.media_type, part.subtype)
    }

    #[test]
    fn a_file_keeps_the_type_it_was_stored_with_without_its_parameters() {
        assert_eq!(served_type("image/svg+xml"), "image/svg+xml");
        assert_eq!(served_type("text/plain; charset=utf-8"), "text/plain");
    }

    #[test]
    fn a_file_whose_type_is_not_one_is_an_octet_stream() {
        assert_eq!(served_type(""), "application/octet-stream");
        assert_eq!(served_type("text"), "application/octet-stream");
        assert_eq!(served_type("a/b\r\nX-Injected: yes"), "application/octet-stream");
    }

    #[test]
    fn a_file_of_a_type_that_may_not_be_in_base64_is_an_octet_stream() {
        assert_eq!(served_type("message/rfc822"), "application/octet-stream");
        assert_eq!(served_type("multipart/mixed"), "application/octet-stream");
    }

    #[test]
    fn a_part_has_the_size_and_the_lines_of_its_content() {
        let header = with_files(&[("a.txt", "text/plain", 58), ("b.txt", "text/plain", 0)]);
        let sizes: Vec<(usize, usize)> =
            parts(&header, "one\r\ntwo").iter().map(|part| (part.size, part.lines)).collect();
        assert_eq!(sizes, [(8, 2), (84, 2), (0, 0)]);
    }

    #[test]
    fn the_size_under_other_fields_counts_them_and_the_blank_line_in_place_of_the_header() {
        let fields = "Lines: 13\r\n";
        assert_eq!(size_with_fields(fields, &header(), "Hello world", &node()), 24);
        let with_a_file = with_files(&[("map.bin", "application/octet-stream", 2)]);
        assert_eq!(size_with_fields(fields, &with_a_file, "Hello world", &node()), 293);
    }

    #[test]
    fn the_lines_of_a_message_are_those_of_its_body_or_of_all_its_parts() {
        assert_eq!(lines(&header(), "", &node()), 0);
        assert_eq!(lines(&header(), "one\r\ntwo", &node()), 2);
        let with_two_files = with_files(&[("a.txt", "text/plain", 58), ("b.txt", "text/plain", 0)]);
        assert_eq!(lines(&with_two_files, "one\r\ntwo", &node()), 21);
    }

    #[test]
    fn an_address_is_the_call_at_the_node_in_lowercase() {
        assert_eq!(address("VK2DOT", &node()), "vk2dot@n7lem-1");
    }

    #[test]
    fn the_local_part_for_a_word_has_what_no_address_may_hold_in_hex() {
        assert_eq!(address(b"M\xDCLLER", &node()), "m%DCller@n7lem-1");
        assert_eq!(address("Müller", &node()), "m%C3%BCller@n7lem-1");
        assert_eq!(address("50%", &node()), "50%25@n7lem-1");
        assert_eq!(address("A,B", &node()), "a%2Cb@n7lem-1");
        assert_eq!(address("WX.NE", &node()), "wx.ne@n7lem-1");
        assert_eq!(address("AT&T", &node()), "at&t@n7lem-1");
    }

    #[test]
    fn an_addressee_is_read_from_the_hex_of_a_local_part() {
        use urf_mail::message::testing::recipient;
        let read = |local: &str| addressee(&recipient(local));
        assert_eq!(read("w1aw"), Some(recipient("W1AW")));
        assert_eq!(read("m%dcller"), Some(recipient(b"M\xDCLLER")));
        for bad in ["50%", "m%zz", "a%20b", "%0d"] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_message_id_is_the_number_at_the_node() {
        assert_eq!(message_id(message::Id(42), &node()), "<42@n7lem-1>");
    }

    #[test]
    fn a_date_is_rfc_5322_in_utc() {
        assert_eq!(date(Timestamp::UNIX_EPOCH), "Thu, 1 Jan 1970 00:00:00 +0000");
        assert_eq!(
            date(Timestamp::from_second(1_709_164_800).unwrap()),
            "Thu, 29 Feb 2024 00:00:00 +0000"
        );
    }

    #[test]
    fn a_message_renders_as_headers_a_blank_line_and_the_body() {
        assert_eq!(
            render(&header(), "Hello world", &[], &node()),
            "From: <vk2dot@n7lem-1>\r\n\
             To: <w1aw@n7lem-1>\r\n\
             Subject: Test subject\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <42@n7lem-1>\r\n\
             \r\n\
             Hello world"
        );
    }

    #[test]
    fn a_body_beyond_ascii_is_declared_to_be_utf_8() {
        assert_eq!(
            render(&header(), "Grüße", &[], &node()),
            "From: <vk2dot@n7lem-1>\r\n\
             To: <w1aw@n7lem-1>\r\n\
             Subject: Test subject\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <42@n7lem-1>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: 8bit\r\n\
             \r\n\
             Grüße"
        );
    }

    #[test]
    fn a_subject_with_a_line_break_cannot_add_a_header() {
        let mut header = header();
        header.subject = "Hi\r\nX-Injected: yes".into();
        assert_eq!(
            headers(&header, "", &node()),
            "From: <vk2dot@n7lem-1>\r\n\
             To: <w1aw@n7lem-1>\r\n\
             Subject: Hi  X-Injected: yes\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <42@n7lem-1>\r\n"
        );
    }

    #[test]
    fn a_subject_beyond_ascii_is_an_encoded_word() {
        let mut header = header();
        header.subject = "Übung".into();
        assert_eq!(
            headers(&header, "", &node()).lines().nth(2),
            Some("Subject: =?utf-8?B?w5xidW5n?=")
        );
    }

    #[test]
    fn a_line_break_encoded_in_a_subject_or_a_name_is_a_space() {
        let content = Content::parse(
            "Subject: =?utf-8?Q?x=0D/EX=0DK_1?=\r\n\
             Content-Type: multipart/mixed; boundary=B\r\n\
             \r\n\
             --B\r\n\
             Content-Type: application/pdf\r\n\
             Content-Disposition: attachment; filename*=utf-8''a%0D%0Ab.pdf\r\n\
             \r\n\
             73\r\n\
             --B--\r\n",
        );
        assert_eq!(content.subject.as_bstr(), "x /EX K 1");
        assert_eq!(content.attachments[0].name.as_bstr(), "a  b.pdf");
    }

    #[test]
    fn a_message_without_headers_is_all_body() {
        let content = Content::parse("Just text\r\nmore");
        assert_eq!(
            (content.subject, content.body.as_str(), content.attachments.len()),
            ("".into(), "Just text\nmore", 0)
        );
    }

    #[test]
    fn every_part_of_a_message_is_in_its_body_or_among_its_attachments() {
        let content = Content::parse(
            "Content-Type: multipart/mixed; boundary=B\r\n\
             \r\n\
             --B\r\n\
             Content-Type: text/plain\r\n\
             \r\n\
             Above\r\n\
             --B\r\n\
             Content-Type: image/png; name=map.png\r\n\
             Content-Disposition: inline\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             AQID\r\n\
             --B\r\n\
             Content-Type: application/pdf\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             BAUG\r\n\
             --B\r\n\
             Content-Type: text/plain\r\n\
             \r\n\
             Below\r\n\
             --B--\r\n",
        );
        assert_eq!(content.body, "Above\nBelow");
        assert_eq!(
            content.attachments,
            [
                urf_mail::Attachment::new("map.png".into(), "image/png".into(), vec![1, 2, 3]),
                urf_mail::Attachment::new(
                    "attachment_1".into(),
                    "application/pdf".into(),
                    vec![4, 5, 6]
                ),
            ]
        );
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        fn file() -> impl Strategy<Value = urf_mail::Attachment> {
            let types = vec!["application/octet-stream", "image/png", "text/plain"];
            (
                "[a-zü][a-zü \"\\\\.]{0,30}[a-zü]",
                proptest::sample::select(types).prop_map(str::to_owned),
                proptest::collection::vec(any::<u8>(), 0..200),
            )
                .prop_map(|(name, content_type, data)| {
                    urf_mail::Attachment::new(name.into(), content_type, data)
                })
        }

        fn message_of(files: &[urf_mail::Attachment]) -> (message::Header, Vec<Vec<u8>>) {
            let mut header = header();
            header.attachments = files
                .iter()
                .map(|file| message::Attachment {
                    name: file.name.clone(),
                    content_type: file.content_type.clone(),
                    size: file.data.len(),
                })
                .collect();
            (header, files.iter().map(|file| file.data.to_vec()).collect())
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn the_local_part_for_a_word_is_ascii_and_reads_back_as_the_word(
                word in urf_mail::message::testing::level()
                    .prop_filter_map("not a word", message::Recipient::new),
            ) {
                let local = local_part_for(word.as_bstr());
                prop_assert!(local.is_ascii());
                let written = message::Recipient::new(&local).unwrap();
                prop_assert_eq!(addressee(&written), Some(word));
            }

            #[test]
            fn a_message_id_reads_back_as_its_number(number in any::<u32>()) {
                let written = message_id(message::Id(number), &node());
                prop_assert_eq!(parse_message_id(&written, &node()), Some(message::Id(number)));
            }

            #[test]
            fn the_size_of_a_message_is_the_length_of_what_is_rendered(
                body in "([ -~ü]{0,20}(\r\n|\n)?){0,5}",
                files in proptest::collection::vec(file(), 0..4),
            ) {
                let (header, data) = message_of(&files);
                prop_assert_eq!(
                    size(&header, &body, &node()),
                    render(&header, &body, &data, &node()).len()
                );
            }

            #[test]
            fn the_lines_of_a_message_are_the_lines_of_its_text(
                body in "([ -~ü]{0,20}(\r\n|\n)?){0,5}",
                files in proptest::collection::vec(file(), 0..4),
            ) {
                let (header, data) = message_of(&files);
                prop_assert_eq!(
                    lines(&header, &body, &node()),
                    text(&header, &body, &data, &node()).lines().count()
                );
            }

            #[test]
            fn the_attachments_of_a_rendered_message_read_back(
                body in "[a-zü]{1,20}(\r\n[a-zü]{1,20}){0,3}",
                files in proptest::collection::vec(file(), 0..4),
            ) {
                let (header, data) = message_of(&files);
                let content = Content::parse(&render(&header, &body, &data, &node()));
                prop_assert_eq!(content.body, body.replace("\r\n", "\n"));
                prop_assert_eq!(content.attachments, files);
            }

            #[test]
            fn any_text_is_content(
                octets in any::<Vec<u8>>(),
                headers in "([A-Za-z-]{1,12}: [^\r\n]{0,40}\r\n){0,5}",
                body in any::<Vec<u8>>(),
            ) {
                let _ = Content::parse(&octets);
                let _ = Content::parse(&[headers.as_bytes(), b"\r\n", body.as_slice()].concat());
            }
        }
    }
}
