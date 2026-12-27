// SPDX-License-Identifier: ISC

use std::borrow::Cow;

use bstr::{BString, ByteSlice as _};
use encodify::base64::MIME;
use encodify::hex::PERCENT;
use encodify::qp::Q_TEXT;
use encodify::rfc2047;
use jiff::Timestamp;
use mail_builder::headers::address::Address;
use mail_builder::headers::content_type::ContentType;
use mail_builder::headers::date::Date;
use mail_builder::headers::message_id::MessageId;
use mail_builder::headers::raw::Raw;
use mail_builder::headers::text::Text;
use mail_builder::headers::{Header, HeaderType};
use mail_parser::decoders::charsets;
use mail_parser::decoders::html::html_to_text;
use mail_parser::{HeaderName, MessageParser, MessagePart, PartKind};
use mime_guess::Mime;
use winnow::ascii::multispace0;
use winnow::combinator::{alt, delimited, preceded, repeat, separated_pair, terminated};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{self, none_of, take_till, take_while};

use urf::station;
use urf_mail::charset::Charset;
use urf_mail::message;

use crate::percent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Station {
    pub id: station::Id,
    pub charset: Charset,
}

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
    pub body: BString,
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
            body: raw.as_ref().replace("\r\n", "\n").into(),
            attachments: Vec::new(),
        }
    }

    pub fn of(message: &mail_parser::Message<'_>) -> Self {
        Self {
            message_id: message.message_id().map(str::to_owned),
            subject: message
                .headers()
                .get(HeaderName::Subject)
                .map(|field| unfolded(field.raw_value()).trim_ascii().into())
                .unwrap_or_default(),
            body: bstr::join("\n", message.text_body().filter_map(text_of)).into(),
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

fn unfolded(value: &[u8]) -> Vec<u8> {
    value.replace("\r\n", "").replace("\n", "")
}

fn text_of(part: MessagePart<'_>) -> Option<Vec<u8>> {
    let text = match part.kind() {
        PartKind::Text => part.decoded(),
        PartKind::Html => html_to_text(&part.text()?).into_bytes().into(),
        _ => return None,
    };
    Some(text.replace("\r\n", "\n"))
}

fn attachment(index: usize, part: MessagePart<'_>) -> urf_mail::Attachment {
    let name = file_name(part).unwrap_or_else(|| format!("attachment_{index}").into_bytes());
    let content_type = match part.content_type().and_then(|ct| Some((ct.ctype(), ct.subtype()?))) {
        Some((kind, sub)) => format!("{kind}/{sub}"),
        None => mime_guess::from_path(name.to_path_lossy()).first_or_octet_stream().to_string(),
    };
    urf_mail::Attachment::new(name.into(), content_type, part.decoded().into_owned())
}

fn file_name(part: MessagePart<'_>) -> Option<Vec<u8>> {
    let disposition = part.content_disposition().and_then(|field| field.attribute("filename"));
    let content_type = part.content_type().and_then(|field| field.attribute("name"));
    octets_of_parameter(part, HeaderName::ContentDisposition, "filename")
        .or_else(|| disposition.map(|name| name.as_bytes().to_vec()))
        .or_else(|| octets_of_parameter(part, HeaderName::ContentType, "name"))
        .or_else(|| content_type.map(|name| name.as_bytes().to_vec()))
}

fn octets_of_parameter(
    part: MessagePart<'_>,
    field: HeaderName<'_>,
    wanted: &str,
) -> Option<Vec<u8>> {
    let value = part.headers().get(field)?.raw_value();
    if value.is_utf8() {
        return None;
    }
    let mut input = value;
    let parameters: winnow::Result<Vec<(&[u8], Vec<u8>)>> =
        preceded(take_till(0.., b';'), repeat(0.., parameter)).parse_next(&mut input);
    let mut parameters = parameters.ok()?.into_iter();
    parameters
        .find(|(name, _)| name.eq_ignore_ascii_case(wanted.as_bytes()))
        .map(|(_, value)| value)
}

fn parameter<'a>(input: &mut &'a [u8]) -> winnow::Result<(&'a [u8], Vec<u8>)> {
    let name = take_while(1.., |octet: u8| octet.is_ascii_graphic() && !b"=;".contains(&octet));
    let quoted =
        delimited(b'"', repeat(0.., alt((preceded(b'\\', token::any), none_of(b'"')))), b'"');
    let bare = take_till(1.., |octet: u8| octet == b';' || octet.is_ascii_whitespace());
    let value = alt((quoted, bare.map(<[u8]>::to_vec)));
    let equals = (multispace0, b'=', multispace0);
    preceded((multispace0, b';', multispace0), separated_pair(name, equals, value))
        .parse_next(input)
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

pub fn decoded<'a>(text: &'a [u8], charset: &Charset) -> Cow<'a, str> {
    charsets::decode(charset.label(text).as_bytes(), text)
}

pub fn decoded_field(value: &[u8], charset: &Charset) -> String {
    let text = decoded(value, charset);
    rfc2047::decode_text(text.as_bytes(), charsets::decode_append).into_owned()
}

pub fn subject(text: &[u8], charset: &Charset) -> String {
    field("Subject", &subject_value(text, charset))
}

pub fn subject_value<'a>(text: &'a [u8], charset: &Charset) -> HeaderType<'a> {
    match text.to_str() {
        Ok(text) => Text::new(text).into(),
        Err(_) => Raw::new(encoded_words(text, charset)).into(),
    }
}

fn encoded_words(text: &[u8], charset: &Charset) -> String {
    const LONGEST: usize = 76 - "Subject: ".len();
    let room = LONGEST - "=?".len() - charset.as_str().len() - "?Q??=".len();
    let mut words = Vec::new();
    let mut word = String::new();
    for encoded in text.iter().map(|octet| Q_TEXT.encode_byte(*octet)) {
        if word.len() + encoded.len() > room {
            words.push(std::mem::take(&mut word));
        }
        word.push_str(encoded);
    }
    words.push(word);
    let words = words.iter().map(|word| format!("=?{charset}?Q?{word}?="));
    words.collect::<Vec<_>>().join(" ")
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
pub enum FileName {
    Text(String),
    Extended(String),
}

impl FileName {
    pub fn new(name: &[u8], charset: &Charset) -> Self {
        match name.to_str() {
            Ok(name) => Self::Text(name.to_owned()),
            Err(_) => Self::Extended(format!("{charset}''{}", PERCENT.encode(name))),
        }
    }

    pub fn disposition(&self) -> HeaderType<'_> {
        match self {
            Self::Text(name) => {
                ContentType::new("attachment").attribute("filename", name.as_str()).into()
            }
            Self::Extended(value) => Raw::new(format!("attachment; filename*={value}")).into(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Part {
    pub media_type: String,
    pub subtype: String,
    pub charset: Option<String>,
    pub file_name: Option<FileName>,
    pub transfer_encoding: &'static str,
    pub size: usize,
    pub lines: usize,
}

impl Part {
    fn text(body: &[u8], charset: &Charset) -> Self {
        Self {
            media_type: "text".to_owned(),
            subtype: "plain".to_owned(),
            charset: Some(charset.label(body).to_owned()),
            file_name: None,
            transfer_encoding: if body.is_ascii() { "7bit" } else { "8bit" },
            size: body.len(),
            lines: body.lines().count(),
        }
    }

    fn file(file: &message::Attachment, charset: &Charset) -> Self {
        const OCTETS_PER_LINE: usize = 57;
        let (media_type, subtype) = media_type(&file.content_type);
        Self {
            media_type,
            subtype,
            charset: None,
            file_name: Some(FileName::new(&file.name, charset)),
            transfer_encoding: "base64",
            size: MIME.encoded_len(file.size),
            lines: file.size.div_ceil(OCTETS_PER_LINE),
        }
    }

    pub fn fields(&self) -> String {
        let Self { media_type, subtype, transfer_encoding, .. } = self;
        let charset =
            self.charset.as_ref().map(|name| format!("; charset={name}")).unwrap_or_default();
        let disposition =
            self.file_name.as_ref().map(|name| field("Content-Disposition", &name.disposition()));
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

pub fn parts(header: &message::Header, body: &[u8], home: &Station) -> Vec<Part> {
    std::iter::once(Part::text(body, &home.charset)).chain(files(header, home)).collect()
}

pub fn contents<'a>(body: &'a [u8], files: &'a [Vec<u8>]) -> impl Iterator<Item = Cow<'a, [u8]>> {
    let files = files.iter().map(|file| MIME.encode(file).into_bytes().into());
    std::iter::once(Cow::from(body)).chain(files)
}

fn boundary(id: message::Id, node_id: &station::Id) -> String {
    format!("=_{id}_{}", node_id.to_string().to_ascii_lowercase())
}

pub fn content_fields(header: &message::Header, body: &[u8], home: &Station) -> String {
    const VERSION: &str = "MIME-Version: 1.0\r\n";
    let text = Part::text(body, &home.charset);
    if !header.attachments.is_empty() {
        let mixed = ContentType::new("multipart/mixed")
            .attribute("boundary", boundary(header.id, &home.id));
        return format!(
            "{VERSION}{}Content-Transfer-Encoding: {}\r\n",
            field("Content-Type", &mixed),
            text.transfer_encoding,
        );
    }
    if body.is_ascii() { String::new() } else { format!("{VERSION}{}", text.fields()) }
}

pub fn headers(header: &message::Header, body: &[u8], home: &Station) -> String {
    [
        from(&header.from, &home.id),
        to(&header.dst, &home.id),
        subject(&header.subject, &home.charset),
        field("Date", &Date::new(header.created.as_second())),
        field("Message-ID", &MessageId::new(message_id_atom(header.id, &home.id))),
        content_fields(header, body, home),
    ]
    .concat()
}

pub fn text(header: &message::Header, body: &[u8], files: &[Vec<u8>], home: &Station) -> BString {
    if header.attachments.is_empty() {
        return body.into();
    }
    let boundary = boundary(header.id, &home.id);
    let mut text = Vec::new();
    for (part, content) in parts(header, body, home).iter().zip(contents(body, files)) {
        text.extend_from_slice(format!("--{boundary}\r\n{}\r\n", part.fields()).as_bytes());
        text.extend_from_slice(&content);
        text.extend_from_slice(b"\r\n");
    }
    text.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    text.into()
}

pub fn render(header: &message::Header, body: &[u8], files: &[Vec<u8>], home: &Station) -> BString {
    let headers = headers(header, body, home);
    [headers.as_bytes(), b"\r\n", &text(header, body, files, home)].concat().into()
}

pub fn size(header: &message::Header, body: &[u8], home: &Station) -> usize {
    size_with_fields(&headers(header, body, home), header, body, home)
}

pub fn size_with_fields(
    fields: &str,
    header: &message::Header,
    body: &[u8],
    home: &Station,
) -> usize {
    let encoded: usize = files(header, home).map(|file| file.size).sum();
    let text = text_with_empty_files(header, body, home);
    fields.len() + "\r\n".len() + text.len() + encoded
}

pub fn lines(header: &message::Header, body: &[u8], home: &Station) -> usize {
    let encoded: usize = files(header, home).map(|file| file.lines).sum();
    text_with_empty_files(header, body, home).lines().count() + encoded
}

fn files(header: &message::Header, home: &Station) -> impl Iterator<Item = Part> {
    header.attachments.iter().map(|file| Part::file(file, &home.charset))
}

fn text_with_empty_files(header: &message::Header, body: &[u8], home: &Station) -> BString {
    text(header, body, &vec![Vec::new(); header.attachments.len()], home)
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

    fn home() -> Station {
        Station { id: node(), charset: Charset::default() }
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
            render(&header, b"Hello world", &[vec![1, 2]], &home()),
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
            content_fields(&header, "Grüße".as_bytes(), &home()),
            "MIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"=_42_n7lem-1\"\r\n\
             Content-Transfer-Encoding: 8bit\r\n"
        );
        assert_eq!(
            parts(&header, "Grüße".as_bytes(), &home())[0].fields(),
            "Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: 8bit\r\n"
        );
    }

    #[test]
    fn a_file_name_beyond_ascii_is_written_as_rfc_2231_has_it() {
        let header = with_files(&[("Grüße, 1.txt", "text/plain", 2)]);
        assert_eq!(
            parts(&header, b"", &home())[1].fields(),
            "Content-Type: text/plain\r\n\
             Content-Disposition: attachment; filename*=UTF-8''Gr%C3%BC%C3%9Fe%2C%201.txt\r\n\
             Content-Transfer-Encoding: base64\r\n"
        );
        assert_eq!(extended_value("Grüße, 1.txt"), "UTF-8''Gr%C3%BC%C3%9Fe%2C%201.txt");
    }

    fn served_type(content_type: &str) -> String {
        let header = with_files(&[("a", content_type, 0)]);
        let part = &parts(&header, b"", &home())[1];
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
        let sizes: Vec<(usize, usize)> = parts(&header, b"one\r\ntwo", &home())
            .iter()
            .map(|part| (part.size, part.lines))
            .collect();
        assert_eq!(sizes, [(8, 2), (84, 2), (0, 0)]);
    }

    #[test]
    fn the_size_under_other_fields_counts_them_and_the_blank_line_in_place_of_the_header() {
        let fields = "Lines: 13\r\n";
        assert_eq!(size_with_fields(fields, &header(), b"Hello world", &home()), 24);
        let with_a_file = with_files(&[("map.bin", "application/octet-stream", 2)]);
        assert_eq!(size_with_fields(fields, &with_a_file, b"Hello world", &home()), 293);
    }

    #[test]
    fn the_lines_of_a_message_are_those_of_its_body_or_of_all_its_parts() {
        assert_eq!(lines(&header(), b"", &home()), 0);
        assert_eq!(lines(&header(), b"one\r\ntwo", &home()), 2);
        let with_two_files = with_files(&[("a.txt", "text/plain", 58), ("b.txt", "text/plain", 0)]);
        assert_eq!(lines(&with_two_files, b"one\r\ntwo", &home()), 21);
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
            render(&header(), b"Hello world", &[], &home()),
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
            render(&header(), "Grüße".as_bytes(), &[], &home()),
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
            headers(&header, b"", &home()),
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
            headers(&header, b"", &home()).lines().nth(2),
            Some("Subject: =?utf-8?B?w5xidW5n?=")
        );
    }

    #[test]
    fn a_subject_that_is_not_utf_8_is_an_encoded_word_in_the_configured_character_set() {
        let latin_1 = Charset::default();
        let koi8_r = "koi8-r".parse().unwrap();
        assert_eq!(subject(b"Tr\xE8s bien", &latin_1), "Subject: =?iso-8859-1?Q?Tr=E8s_bien?=\r\n");
        assert_eq!(subject(b"\xF0\xD2_=?", &koi8_r), "Subject: =?koi8-r?Q?=F0=D2=5F=3D=3F?=\r\n");
        assert_eq!(subject("é".as_bytes(), &latin_1), "Subject: =?utf-8?B?w6k=?=\r\n");
    }

    #[test]
    fn a_long_subject_that_is_not_utf_8_is_folded_between_encoded_words() {
        let first = "=E8".repeat(16);
        let second = "=E8".repeat(4);
        assert_eq!(
            subject(&[0xE8; 20], &Charset::default()),
            format!(
                "Subject: =?iso-8859-1?Q?{first}?=\r\n \
                 =?iso-8859-1?Q?{second}?=\r\n"
            )
        );
    }

    #[test]
    fn a_body_that_is_not_utf_8_is_declared_in_the_configured_character_set() {
        let declared = |body: &[u8], charset: &str| {
            let home = Station { id: node(), charset: charset.parse().unwrap() };
            content_fields(&header(), body, &home)
        };
        assert_eq!(
            declared(b"Tr\xE8s bien", "iso-8859-1"),
            "MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=iso-8859-1\r\n\
             Content-Transfer-Encoding: 8bit\r\n"
        );
        assert_eq!(
            declared(b"\xF0\xD2", "koi8-r"),
            "MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=koi8-r\r\n\
             Content-Transfer-Encoding: 8bit\r\n"
        );
        assert_eq!(
            declared(b"\xC3\xA9", "koi8-r"),
            "MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\
             Content-Transfer-Encoding: 8bit\r\n"
        );
    }

    #[test]
    fn a_message_that_is_not_utf_8_is_rendered_with_its_octets_unchanged() {
        let mut header = header();
        header.subject = b"Tr\xE8s bien".into();
        let rendered = render(&header, b"\xC7a va ?", &[], &home());
        let expected = b"From: <vk2dot@n7lem-1>\r\n\
             To: <w1aw@n7lem-1>\r\n\
             Subject: =?iso-8859-1?Q?Tr=E8s_bien?=\r\n\
             Date: Tue, 14 Nov 2023 22:13:20 +0000\r\n\
             Message-ID: <42@n7lem-1>\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=iso-8859-1\r\n\
             Content-Transfer-Encoding: 8bit\r\n\
             \r\n\
             \xC7a va ?";
        assert_eq!(rendered.as_bstr(), expected.as_bstr());
    }

    #[test]
    fn a_file_name_that_is_not_utf_8_is_written_in_the_configured_character_set() {
        let mut header = with_files(&[("a", "text/plain", 2)]);
        header.attachments[0].name = b"Tr\xE8s, 1.txt".into();
        assert_eq!(
            parts(&header, b"", &home())[1].fields(),
            "Content-Type: text/plain\r\n\
             Content-Disposition: attachment; filename*=iso-8859-1''Tr%E8s%2C%201.txt\r\n\
             Content-Transfer-Encoding: base64\r\n"
        );
    }

    #[test]
    fn a_subject_is_read_as_it_was_written_with_its_folds_undone() {
        let subject =
            |field: &[u8]| Content::parse(&[field, b"\r\nFrom: <a@b>\r\n\r\nx"].concat()).subject;
        assert_eq!(
            subject(b"Subject: =?iso-8859-1?Q?Tr=E8s_bien?=").as_bstr(),
            "=?iso-8859-1?Q?Tr=E8s_bien?="
        );
        assert_eq!(subject(b"Subject: Tr\xE8s bien").as_bstr(), b"Tr\xE8s bien".as_bstr());
        assert_eq!(subject(b"Subject: one\r\n two\r\n\tthree ").as_bstr(), "one two three");
        assert_eq!(subject(b"X-Mailer: y").as_bstr(), "");
    }

    #[test]
    fn a_body_is_the_octets_that_were_sent_whatever_character_set_they_are_said_to_be_in() {
        let body = |fields: &str, body: &[u8]| {
            Content::parse(&[fields.as_bytes(), b"\r\n", body].concat()).body
        };
        assert_eq!(body("Subject: x\r\n", b"caf\xE9\r\nbar"), b"caf\xE9\nbar".as_bstr());
        let latin_1 = "Content-Type: text/plain; charset=iso-8859-1\r\n";
        assert_eq!(body(latin_1, b"caf\xE9"), b"caf\xE9".as_bstr());
        let quoted = format!("{latin_1}Content-Transfer-Encoding: quoted-printable\r\n");
        assert_eq!(body(&quoted, b"caf=E9"), b"caf\xE9".as_bstr());
        let encoded = format!("{latin_1}Content-Transfer-Encoding: base64\r\n");
        assert_eq!(body(&encoded, b"Y2Fm6Q=="), b"caf\xE9".as_bstr());
        assert_eq!(Content::unparsed(b"caf\xE9\r\nbar").body, b"caf\xE9\nbar".as_bstr());
    }

    #[test]
    fn a_file_name_written_in_octets_that_are_not_utf_8_keeps_them() {
        let name = |fields: &[u8]| {
            let parts = [
                b"Content-Type: multipart/mixed; boundary=B\r\n\r\n--B\r\n".as_slice(),
                fields,
                b"\r\n\r\n73\r\n--B--\r\n",
            ];
            Content::parse(&parts.concat()).attachments.remove(0).name
        };
        assert_eq!(
            name(b"Content-Disposition: attachment; size=2; FileName=\"Tr\xE8s; \\\"1\\\".pdf\"")
                .as_bstr(),
            b"Tr\xE8s; \"1\".pdf".as_bstr()
        );
        assert_eq!(
            name(b"Content-Type: application/pdf; name=Tr\xE8s.pdf").as_bstr(),
            b"Tr\xE8s.pdf".as_bstr()
        );
        assert_eq!(
            name(b"Content-Disposition: attachment;\r\n filename*=iso-8859-1''Tr%E8s.pdf")
                .as_bstr(),
            "Très.pdf"
        );
    }

    #[test]
    fn text_is_decoded_in_the_character_set_it_would_be_labeled_with() {
        let latin_1 = Charset::default();
        assert_eq!(decoded(b"Tr\xE8s bien", &latin_1), "Très bien");
        assert_eq!(decoded(b"\xC3\xA9", &latin_1), "é");
        assert_eq!(decoded(b"\xF0\xD2", &"koi8-r".parse().unwrap()), "Пр");
        let shift_jis = "shift_jis".parse().unwrap();
        assert_eq!(decoded(b"\x83\x65\x83\x58\x83\x67", &shift_jis), "テスト");
        assert_eq!(decoded_field(b"Tr\xE8s bien", &latin_1), "Très bien");
        assert_eq!(decoded_field(b"=?koi8-r?Q?=F0=D2?= x", &latin_1), "Пр x");
    }

    #[test]
    fn a_line_break_encoded_in_a_name_is_a_space_and_in_a_subject_stays_encoded() {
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
        assert_eq!(content.subject.as_bstr(), "=?utf-8?Q?x=0D/EX=0DK_1?=");
        assert_eq!(content.attachments[0].name.as_bstr(), "a  b.pdf");
    }

    #[test]
    fn a_message_without_headers_is_all_body() {
        let content = Content::parse("Just text\r\nmore");
        assert_eq!(
            (content.subject, content.body, content.attachments.len()),
            ("".into(), "Just text\nmore".into(), 0)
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
                    size(&header, body.as_bytes(), &home()),
                    render(&header, body.as_bytes(), &data, &home()).len()
                );
            }

            #[test]
            fn the_lines_of_a_message_are_the_lines_of_its_text(
                body in "([ -~ü]{0,20}(\r\n|\n)?){0,5}",
                files in proptest::collection::vec(file(), 0..4),
            ) {
                let (header, data) = message_of(&files);
                prop_assert_eq!(
                    lines(&header, body.as_bytes(), &home()),
                    text(&header, body.as_bytes(), &data, &home()).lines().count()
                );
            }

            #[test]
            fn the_attachments_of_a_rendered_message_read_back(
                body in "[a-zü]{1,20}(\r\n[a-zü]{1,20}){0,3}",
                files in proptest::collection::vec(file(), 0..4),
            ) {
                let (header, data) = message_of(&files);
                let content = Content::parse(&render(&header, body.as_bytes(), &data, &home()));
                prop_assert_eq!(content.body, body.replace("\r\n", "\n"));
                prop_assert_eq!(content.attachments, files);
            }

            #[test]
            fn a_body_of_any_octets_is_declared_and_reads_back(
                lines in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..20), 0..5),
            ) {
                let mut body = lines.join(&b'\n');
                body.retain(|octet| *octet != b'\r');
                let content = Content::parse(&render(&header(), &body, &[], &home()));
                prop_assert_eq!(content.body, body.as_bstr());
            }

            #[test]
            fn the_encoded_words_of_a_subject_decode_to_the_text_and_no_line_is_longer_than_76(
                before in "[!-~]([ -~]{0,60}[!-~])?",
                after in proptest::collection::vec(0x80u8.., 1..60),
            ) {
                let charset = Charset::default();
                let text = [before.as_bytes(), b"\xFF", &after, b"\xFF"].concat();
                prop_assume!(text.to_str().is_err());
                let written = subject(&text, &charset);
                prop_assert!(written.lines().all(|line| line.len() <= 76));
                let value = field_value(&written, "Subject");
                prop_assert_eq!(decoded_field(value.as_bytes(), &charset), decoded(&text, &charset));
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
