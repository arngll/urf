// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use mail_builder::headers::Header;
use mail_builder::headers::address::Address;
use mail_builder::headers::date::Date;
use mail_builder::headers::message_id::MessageId;
use mail_builder::headers::text::Text;
use mail_parser::MessageParser;
use winnow::combinator::terminated;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take_while;

use urf::station;
use urf_mail::message;

pub(crate) fn address(call: &str, node_id: &station::Id) -> String {
    format!("{}@{}", call.to_ascii_lowercase(), node_id.to_string().to_ascii_lowercase())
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
    station::Callsign::new(local_part(addr))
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
        message::Originator::Station(sender) => address(sender, node_id),
        message::Originator::Email(address) => address.to_string(),
    }
}

pub fn from(originator: &message::Originator, node_id: &station::Id) -> String {
    field("From", &Address::new_address(None::<&str>, sender_address(originator, node_id)))
}

pub fn recipient_address(dst: &message::Destination, node_id: &station::Id) -> String {
    match dst {
        message::Destination::Station { to, .. } => address(to, node_id),
        message::Destination::Email(address) => address.to_string(),
    }
}

fn to(dst: &message::Destination, node_id: &station::Id) -> String {
    field("To", &Address::new_address(None::<&str>, recipient_address(dst, node_id)))
}

pub fn date(at: Timestamp) -> String {
    Date::new(at.as_second()).to_rfc822()
}

pub fn content_fields(body: &str) -> &'static str {
    if body.is_ascii() {
        return "";
    }
    "MIME-Version: 1.0\r\n\
     Content-Type: text/plain; charset=utf-8\r\n\
     Content-Transfer-Encoding: 8bit\r\n"
}

pub fn headers(header: &message::Header, body: &str, node_id: &station::Id) -> String {
    [
        from(&header.from, node_id),
        to(&header.dst, node_id),
        subject(header.subject.as_str()),
        field("Date", &Date::new(header.created.as_second())),
        field("Message-ID", &MessageId::new(message_id_atom(header.id, node_id))),
        content_fields(body).to_owned(),
    ]
    .concat()
}

pub fn render(header: &message::Header, body: &str, node_id: &station::Id) -> String {
    format!("{}\r\n{body}", headers(header, body, node_id))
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
        assert_eq!(operator("<n7lem@bbs.local>"), station::Callsign::new("N7LEM"));
        assert_eq!(operator("sender@test.com"), station::Callsign::new("SENDER"));
        assert_eq!(operator("<>"), Err(station::Error::Empty));
        assert_eq!(operator("a.b@x"), Err(station::Error::InvalidChar('.')));
    }

    fn node() -> station::Id {
        station::Id::parse("N7LEM-1").unwrap()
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
        assert_eq!(date(Timestamp::UNIX_EPOCH), "Thu, 1 Jan 1970 00:00:00 +0000");
        assert_eq!(
            date(Timestamp::from_second(1_709_164_800).unwrap()),
            "Thu, 29 Feb 2024 00:00:00 +0000"
        );
    }

    #[test]
    fn a_message_renders_as_headers_a_blank_line_and_the_body() {
        assert_eq!(
            render(&header(), "Hello world", &node()),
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
            render(&header(), "Grüße", &node()),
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
        assert_eq!(content.subject.as_str(), "x /EX K 1");
        assert_eq!(content.attachments[0].name.as_str(), "a  b.pdf");
    }

    #[test]
    fn a_message_without_headers_is_all_body() {
        let content = Content::parse("Just text\r\nmore");
        assert_eq!(
            (content.subject.as_str(), content.body.as_str(), content.attachments.len()),
            ("", "Just text\nmore", 0)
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

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn a_message_id_reads_back_as_its_number(number in any::<u32>()) {
                let written = message_id(message::Id(number), &node());
                prop_assert_eq!(parse_message_id(&written, &node()), Some(message::Id(number)));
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
