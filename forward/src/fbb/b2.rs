// SPDX-License-Identifier: ISC

//! B2 (Winlink) encapsulated message (EM) container codec.
//!
//! A B2 message wraps the original message in a MIME-like container with
//! headers (MID, Date, Type, From, To, Subject, Mbo, Content-Type,
//! Content-Transfer-Encoding, Body) followed by the actual message body.
//! The entire container is then LZHUF-compressed for transfer.
//!
//! All header lines use `\r\n` line endings per the wire format.
//!
//! ## Wire Format
//!
//! ```text
//! MID: <bid>\r\n
//! Date: YYYY/MM/DD HH:MM\r\n
//! Type: Private|Bulletin|Traffic\r\n
//! From: <callsign>\r\n
//! To: <callsign_or_category>\r\n
//! Subject: <subject>\r\n
//! Mbo: <origin_bbs>\r\n
//! Content-Type: text/plain\r\n
//! Content-Transfer-Encoding: 8bit\r\n
//! Body: <body_size>\r\n
//! \r\n
//! <body bytes>
//! ```

use bstr::{BString, ByteSlice};
use jiff::Timestamp;
use std::io::Write as _;
use urf_mail::{attachment, message, octets};
use winnow::ascii::line_ending;
use winnow::combinator::{alt, eof, repeat, terminated};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take_till;

/// A file entry in the B2 EM container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    /// File name.
    pub name: attachment::Name,
    pub data: Vec<u8>,
}

/// Parsed B2 encapsulated message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Em {
    /// Message BID (Bulletin ID).
    pub mid: Option<message::Bid>,
    /// When the message was written.
    pub date: Timestamp,
    /// Message type.
    pub msg_type: message::Type,
    pub from: message::Originator,
    /// Destination callsigns or bulletin categories.
    pub to: Vec<message::Destination>,
    /// Message subject.
    pub subject: message::Subject,
    /// Origin BBS callsign.
    pub mbo: BString,
    pub body: Vec<u8>,
    /// File attachments (empty for plain messages).
    pub files: Vec<File>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("missing Type header")]
    MissingType,
    #[error("missing Date header")]
    MissingDate,
    #[error("missing From header")]
    MissingFrom,
    #[error("missing To header")]
    MissingTo,
    #[error("bad Date header {0:?}")]
    BadDate(BString),
    #[error("unknown Type {0:?}")]
    UnknownType(BString),
    #[error("bad Body header {0:?}")]
    BadBody(BString),
    #[error("bad From header {0:?}")]
    BadFrom(BString),
    #[error("bad To header {0:?}")]
    BadTo(BString),
    #[error("bad File header {0:?}")]
    BadFile(BString),
}

fn written(dst: &message::Destination) -> BString {
    match dst {
        message::Destination::Station { to, at: Some(at) } => [&***to, b"@", at].concat().into(),
        message::Destination::Station { at: None, .. } | message::Destination::Email(_) => {
            dst.to_bstring()
        }
    }
}

const DATE_LAYOUT: &str = "%Y/%m/%d %H:%M";

fn parse_date(text: &[u8]) -> Option<Timestamp> {
    let civil = jiff::civil::DateTime::strptime(DATE_LAYOUT, text).ok()?;
    Some(civil.to_zoned_datetime(jiff::tz::TimeZone::UTC).ok()?.timestamp())
}

fn headers(data: &[u8]) -> (Vec<&[u8]>, &[u8]) {
    let mut input = data;
    let lines: Vec<&[u8]> = repeat(
        0..,
        terminated(take_till(1.., *b"\r\n"), alt((line_ending::<_, ContextError>, eof))),
    )
    .parse_next(&mut input)
    .unwrap_or_default();
    let _ = line_ending::<_, ContextError>.parse_next(&mut input);
    (lines, input)
}

fn payload(input: &mut &[u8], size: usize) -> Vec<u8> {
    let (taken, rest) = input.split_at(size.min(input.len()));
    *input = rest;
    taken.to_vec()
}

fn push_header(out: &mut Vec<u8>, name: &str, value: &[u8]) {
    for part in [name.as_bytes(), b": ", value, b"\r\n"] {
        out.extend_from_slice(part);
    }
}

struct Entry {
    size: usize,
    name: attachment::Name,
}

impl Em {
    /// Parse a B2 encapsulated message.
    ///
    /// Handles both `\r\n` (the wire format) and `\n` (legacy) line endings.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let (headers, rest) = headers(data);

        let mut mid = None;
        let mut date = None;
        let mut msg_type = None;
        let mut from = None;
        let mut to = Vec::new();
        let mut subject = message::Subject::default();
        let mut mbo = BString::default();
        let mut body_size: usize = 0;
        let mut entries = Vec::new();
        for (name, value) in headers.iter().filter_map(|line| line.split_once_str(": ")) {
            let value = value.trim_ascii();
            match name {
                b"MID" => mid = message::Bid::new(value),
                b"Date" => {
                    date = Some(parse_date(value).ok_or_else(|| Error::BadDate(value.into()))?)
                }
                b"Type" => {
                    msg_type =
                        Some(octets::parse(value).ok_or_else(|| Error::UnknownType(value.into()))?);
                }
                b"From" => {
                    from = Some(
                        message::Originator::parse(value)
                            .map_err(|_| Error::BadFrom(value.into()))?,
                    );
                }
                b"To" | b"Cc" => {
                    let dst = message::Destination::parse(value)
                        .map_err(|_| Error::BadTo(value.into()))?;
                    if !to.contains(&dst) {
                        to.push(dst);
                    }
                }
                b"Subject" => subject = value.into(),
                b"Mbo" => mbo = value.into(),
                b"Body" => {
                    body_size = octets::parse(value).ok_or_else(|| Error::BadBody(value.into()))?;
                }
                b"File" => {
                    let (size, name) =
                        value.split_once_str(" ").ok_or_else(|| Error::BadFile(value.into()))?;
                    let size = octets::parse(size).ok_or_else(|| Error::BadFile(value.into()))?;
                    entries.push(Entry { size, name: name.trim_ascii().into() });
                }
                _ => {}
            }
        }
        let msg_type = msg_type.ok_or(Error::MissingType)?;
        let date = date.ok_or(Error::MissingDate)?;
        let from = from.ok_or(Error::MissingFrom)?;
        if to.is_empty() {
            return Err(Error::MissingTo);
        }

        let em = Self {
            mid,
            date,
            msg_type,
            from,
            to,
            subject,
            mbo,
            body: Vec::new(),
            files: Vec::new(),
        };
        Ok(em.read_payloads(rest, body_size, entries))
    }

    fn read_payloads(mut self, mut input: &[u8], body_size: usize, entries: Vec<Entry>) -> Self {
        self.body = payload(&mut input, body_size);
        self.files = entries
            .into_iter()
            .map(|entry| File { data: payload(&mut input, entry.size), name: entry.name })
            .collect();
        self
    }

    /// Encode a B2 encapsulated message.
    ///
    /// Returns the complete EM container bytes (headers + body + file data).
    ///
    /// Uses `\r\n` line endings and includes `Content-Type: text/plain` and
    /// `Content-Transfer-Encoding: 8bit` headers per the wire format.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        push_header(&mut out, "MID", self.mid.as_deref().unwrap_or_default());
        let _ = write!(out, "Date: {}\r\n", urf::time::utc(self.date, DATE_LAYOUT));
        let _ = write!(out, "Type: {}\r\n", <&str>::from(self.msg_type));
        push_header(&mut out, "From", &self.from.to_bstring());
        for to in &self.to {
            push_header(&mut out, "To", &written(to));
        }
        push_header(&mut out, "Subject", &self.subject);
        push_header(&mut out, "Mbo", &self.mbo);
        push_header(&mut out, "Content-Type", b"text/plain");
        push_header(&mut out, "Content-Transfer-Encoding", b"8bit");
        let _ = write!(out, "Body: {}\r\n", self.body.len());
        for file in &self.files {
            let size = file.data.len().to_string();
            push_header(&mut out, "File", &[size.as_bytes(), b" ", &file.name].concat());
        }
        out.extend_from_slice(b"\r\n");

        out.extend_from_slice(&self.body);
        for file in &self.files {
            out.extend_from_slice(&file.data);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    mod properties;

    use super::*;
    use urf_mail::message::testing::{originator, station};

    #[test]
    fn a_type_the_b2_header_does_not_name_is_refused() {
        assert_eq!(
            Em::parse(b"MID: X\r\nDate: 2024/01/01 00:00\r\nType: Personal\r\nBody: 0\r\n\r\n"),
            Err(Error::UnknownType("Personal".into()))
        );
    }

    fn at(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> Timestamp {
        jiff::civil::date(year, month, day)
            .at(hour, minute, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
    }

    fn em(mid: &str, msg_type: message::Type, body: &[u8]) -> Em {
        Em {
            mid: message::Bid::new(mid),
            date: at(2024, 1, 15, 14, 30),
            msg_type,
            from: originator("N7LEM"),
            to: vec![station("VK2DOT", "")],
            subject: "Test Message".into(),
            mbo: "RELAY".into(),
            body: body.to_vec(),
            files: Vec::new(),
        }
    }

    fn file(name: &str, data: &[u8]) -> File {
        File { name: name.into(), data: data.to_vec() }
    }

    #[test]
    fn a_to_with_a_bbs_is_written_and_read_as_call_at_bbs() {
        let mut em = em("CT", message::Type::Personal, b"body");
        em.to = vec![station("VK2DOT", "KZ2X.NY.USA.NA")];
        assert_eq!(
            String::from_utf8(em.encode()).unwrap(),
            "MID: CT\r\nDate: 2024/01/15 14:30\r\nType: Private\r\nFrom: N7LEM\r\n\
             To: VK2DOT@KZ2X.NY.USA.NA\r\nSubject: Test Message\r\nMbo: RELAY\r\n\
             Content-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 4\r\n\r\nbody"
        );
        assert_eq!(
            Em::parse(
                b"MID: CT\r\nDate: 2024/01/15 14:30\r\nType: Private\r\nFrom: N7LEM\r\nTo: G8BPQ@GB7XXX\r\n\
                  Body: 0\r\n\r\n"
            )
            .map(|em| em.to),
            Ok(vec![station("G8BPQ", "GB7XXX")])
        );
    }

    fn recipients(lines: &str) -> Result<Vec<message::Destination>, Error> {
        let container = format!(
            "Date: 2024/01/01 00:00\r\nType: Private\r\nFrom: N7LEM\r\n{lines}Body: 0\r\n\r\n"
        );
        Em::parse(container.as_bytes()).map(|em| em.to)
    }

    #[test]
    fn a_headers_text_is_the_octets_that_the_partner_wrote() {
        let container = b"MID: 1_M\xDCLLER\r\nDate: 2024/01/15 14:30\r\nType: Private\r\n\
            From: M\xDCLLER\r\nTo: J\xD6RG@M\xDCNCHEN\r\nSubject: Tr\xE8s bien\r\nMbo: K\xD6LN\r\n\
            Content-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 4\r\n\
            File: 2 Stra\xE1e.txt\r\n\r\nbodyAB";
        let em = Em::parse(container).unwrap();
        assert_eq!(
            em,
            Em {
                mid: message::Bid::new(b"1_M\xDCLLER"),
                date: at(2024, 1, 15, 14, 30),
                msg_type: message::Type::Personal,
                from: originator(b"M\xDCLLER"),
                to: vec![station(b"J\xD6RG", b"M\xDCNCHEN")],
                subject: b"Tr\xE8s bien".into(),
                mbo: b"K\xD6LN".into(),
                body: b"body".to_vec(),
                files: vec![File { name: b"Stra\xE1e.txt".into(), data: b"AB".to_vec() }],
            }
        );
        assert_eq!(em.encode().as_bstr(), container);
    }

    #[test]
    fn each_to_and_cc_names_a_recipient_once() {
        assert_eq!(
            recipients("To: KZ2X\r\nTo: N7LEM@W1AW\r\nCc: VK2DOT\r\nCc: kz2x\r\n"),
            Ok(vec![station("KZ2X", ""), station("N7LEM", "W1AW"), station("VK2DOT", "")])
        );
    }

    #[test]
    fn a_container_from_or_to_what_is_not_a_name_is_refused() {
        assert_eq!(recipients("To: K1ABC W1AW\r\n"), Err(Error::BadTo("K1ABC W1AW".into())));
        assert_eq!(
            recipients("To: K1ABC@W1\u{1b}AW\r\n"),
            Err(Error::BadTo("K1ABC@W1\u{1b}AW".into()))
        );
        assert_eq!(
            recipients("From: N7 LEM\r\nTo: K1ABC\r\n"),
            Err(Error::BadFrom("N7 LEM".into()))
        );
    }

    #[test]
    fn a_container_from_nobody_is_refused() {
        assert_eq!(
            Em::parse(b"Date: 2024/01/01 00:00\r\nType: Private\r\nTo: K1ABC\r\nBody: 0\r\n\r\n"),
            Err(Error::MissingFrom)
        );
    }

    #[test]
    fn a_container_for_nobody_is_refused() {
        assert_eq!(recipients(""), Err(Error::MissingTo));
    }

    #[test]
    fn each_recipient_is_written_on_a_to_line() {
        let mut em = em("CT", message::Type::Personal, b"body");
        em.to = vec![station("KZ2X", ""), station("N7LEM", "W1AW")];
        assert_eq!(
            String::from_utf8(em.encode()).unwrap(),
            "MID: CT\r\nDate: 2024/01/15 14:30\r\nType: Private\r\nFrom: N7LEM\r\n\
             To: KZ2X\r\nTo: N7LEM@W1AW\r\nSubject: Test Message\r\nMbo: RELAY\r\n\
             Content-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 4\r\n\r\nbody"
        );
    }

    #[test]
    fn encode_decode_roundtrip() {
        let em = em("12345_N7LEM", message::Type::Personal, b"Hello world");
        assert_eq!(Em::parse(&em.encode()), Ok(em));
    }

    #[test]
    fn encode_writes_the_wire_format() {
        let mut em = em("CT", message::Type::Personal, b"body");
        em.files = vec![file("doc.txt", b"ABCDE")];
        assert_eq!(
            String::from_utf8(em.encode()).unwrap(),
            "MID: CT\r\nDate: 2024/01/15 14:30\r\nType: Private\r\nFrom: N7LEM\r\nTo: VK2DOT\r\n\
             Subject: Test Message\r\nMbo: RELAY\r\nContent-Type: text/plain\r\n\
             Content-Transfer-Encoding: 8bit\r\nBody: 4\r\nFile: 5 doc.txt\r\n\r\nbodyABCDE"
        );
    }

    #[test]
    fn a_line_break_in_the_subject_or_a_files_name_adds_no_header_line() {
        let mut em = em("CT", message::Type::Personal, b"body");
        em.subject = "x\r\nBody: 0\r\n\r\nK 1".into();
        em.files = vec![file("doc.txt\r\nFile: 9 b", b"ABCDE")];
        assert_eq!(
            String::from_utf8(em.encode()).unwrap(),
            "MID: CT\r\nDate: 2024/01/15 14:30\r\nType: Private\r\nFrom: N7LEM\r\nTo: VK2DOT\r\n\
             Subject: x  Body: 0    K 1\r\nMbo: RELAY\r\nContent-Type: text/plain\r\n\
             Content-Transfer-Encoding: 8bit\r\nBody: 4\r\nFile: 5 doc.txt  File: 9 b\r\n\r\n\
             bodyABCDE"
        );
    }

    #[test]
    fn the_date_is_required_and_read_as_utc() {
        assert_eq!(
            Em::parse(b"MID: X\r\nType: Private\r\nBody: 0\r\n\r\n"),
            Err(Error::MissingDate)
        );
        assert_eq!(
            Em::parse(b"MID: X\r\nDate: yesterday\r\nType: Private\r\nBody: 0\r\n\r\n"),
            Err(Error::BadDate("yesterday".into()))
        );
    }

    #[test]
    fn parse_missing_type_error() {
        let data = b"MID: BID123\r\nFrom: N7LEM\r\n\r\nbody";
        assert_eq!(Em::parse(data).unwrap_err(), Error::MissingType);
    }

    #[test]
    fn parse_refuses_a_type_it_does_not_know() {
        let data = b"MID: BID123\r\nType: Memo\r\n\r\nbody";
        assert_eq!(Em::parse(data).unwrap_err(), Error::UnknownType("Memo".into()));
    }

    #[test]
    fn parse_refuses_a_body_size_that_is_not_a_number() {
        let data = b"MID: BID123\r\nType: Private\r\nBody: lots\r\n\r\nbody";
        assert_eq!(Em::parse(data).unwrap_err(), Error::BadBody("lots".into()));
    }

    #[test]
    fn parse_refuses_a_file_header_without_a_size() {
        let data = b"MID: BID123\r\nType: Private\r\nBody: 4\r\nFile: doc.txt\r\n\r\nbody";
        assert_eq!(Em::parse(data).unwrap_err(), Error::BadFile("doc.txt".into()));
    }

    #[test]
    fn parse_bulletin() {
        let mut em = em("WX_W1AW", message::Type::Bulletin, b"rain");
        em.from = originator("W1AW");
        em.to = vec![station("WX", "")];
        em.subject = "Weather Report".into();
        em.mbo = "ARRL".into();
        assert_eq!(Em::parse(&em.encode()), Ok(em));
    }

    #[test]
    fn empty_body() {
        let em = em("EMPTY", message::Type::Personal, b"");
        assert_eq!(Em::parse(&em.encode()), Ok(em));
    }

    #[test]
    fn body_extraction_respects_size() {
        let em = em("SIZE", message::Type::Personal, b"Hello");
        let mut encoded = em.encode();
        encoded.extend_from_slice(b" World"); // Extra data after body
        assert_eq!(Em::parse(&encoded), Ok(em));
    }

    #[test]
    fn a_short_body_is_what_arrived() {
        let data =
            b"MID: SHORT\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nBody: 10\r\n\r\nHello";
        assert_eq!(Em::parse(data).map(|em| em.body), Ok(b"Hello".to_vec()));
    }

    #[test]
    fn no_separator_means_no_body() {
        let data =
            b"MID: NOSEP\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nBody: 10\r\n";
        assert_eq!(Em::parse(data).map(|em| em.body), Ok(Vec::new()));
    }

    #[test]
    fn traffic_type() {
        let em = em("NTS1", message::Type::Traffic, b"data");
        assert_eq!(Em::parse(&em.encode()).unwrap().msg_type, message::Type::Traffic);
    }

    #[test]
    fn parse_with_extra_whitespace_lf() {
        // Legacy LF-only format should still parse
        let data = b"MID: BID123 \nDate: 2024/01/01 00:00 \nType: Private\nFrom: A\nTo: B\nSubject: Test\nMbo: C\nBody: 3\n\nfoo";
        let em = Em::parse(data).unwrap();
        assert_eq!(em.mid.as_deref(), Some("BID123".into()));
        assert_eq!(em.date, at(2024, 1, 1, 0, 0));
        assert_eq!(em.body, b"foo");
    }

    #[test]
    fn parse_with_crlf_line_endings() {
        // CRLF format (the wire format) should parse correctly
        let data = b"MID: BID456\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nSubject: Test\r\nMbo: C\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 3\r\n\r\nfoo";
        let em = Em::parse(data).unwrap();
        assert_eq!(em.mid.as_deref(), Some("BID456".into()));
        assert_eq!(em.body, b"foo");
    }

    // --- Attachment tests ---

    #[test]
    fn encode_decode_one_attachment() {
        let mut em = em("ATT1", message::Type::Personal, b"Hello");
        em.files = vec![file("doc.txt", b"ABCDE")];
        assert_eq!(Em::parse(&em.encode()), Ok(em));
    }

    #[test]
    fn encode_decode_multiple_attachments() {
        let mut em = em("ATT2", message::Type::Personal, b"body text");
        em.files = vec![file("a.bin", b"AAA"), file("b.txt", b"BBBB"), file("c.dat", b"CC")];
        assert_eq!(Em::parse(&em.encode()), Ok(em));
    }

    #[test]
    fn backward_compat_no_files_lf() {
        // Old-style EM without File: headers and LF line endings should parse fine
        let data = b"MID: OLD\nDate: 2024/01/01 00:00\nType: Private\nFrom: A\nTo: B\nSubject: Old\nMbo: C\nBody: 2\n\nhi";
        let em = Em::parse(data).unwrap();
        assert_eq!(em.mid.as_deref(), Some("OLD".into()));
        assert_eq!(em.body, b"hi");
        assert!(em.files.is_empty());
    }

    #[test]
    fn backward_compat_no_files_crlf() {
        // Old-style EM without File: headers but with CRLF line endings
        let data = b"MID: OLD\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nSubject: Old\r\nMbo: C\r\nBody: 2\r\n\r\nhi";
        let em = Em::parse(data).unwrap();
        assert_eq!(em.mid.as_deref(), Some("OLD".into()));
        assert_eq!(em.body, b"hi");
        assert!(em.files.is_empty());
    }

    #[test]
    fn file_offsets_after_body() {
        // Verify that file data starts exactly after body_size bytes
        let data = b"MID: OFF\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nBody: 10\r\nFile: 3 f.bin\r\n\r\n1234567890XYZ";
        let em = Em::parse(data).unwrap();
        assert_eq!(em.body, b"1234567890");
        assert_eq!(em.files, vec![file("f.bin", b"XYZ")]);
    }

    #[test]
    fn a_missing_file_is_empty() {
        let data =
            b"MID: OFF\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nBody: 4\r\nFile: 3 f.bin\r\nFile: 2 g.bin\r\n\r\nbodyXY";
        let expected = (b"body".to_vec(), vec![file("f.bin", b"XY"), file("g.bin", b"")]);
        assert_eq!(Em::parse(data).map(|em| (em.body, em.files)), Ok(expected));
    }

    #[test]
    fn empty_body_with_attachment() {
        let mut em = em("EB", message::Type::Personal, b"");
        em.files = vec![file("data.bin", b"DATA")];
        assert_eq!(Em::parse(&em.encode()), Ok(em));
    }

    #[test]
    fn an_smtp_sender_keeps_the_address_as_written_both_ways() {
        let c_output = b"MID: XR88I1J160EB\r\nDate: 2009/07/25 18:17\r\nType: Private\r\nFrom: SMTP:john.wiseman@ntlworld.com\r\nTo: G8BPQ\r\nSubject: RE: RMS Test Message\r\nMbo: SMTP\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 13\r\n\r\nHello, World!";
        let em = Em::parse(c_output).unwrap();
        assert_eq!(em.from.to_bstring(), "SMTP:john.wiseman@ntlworld.com");
        assert_eq!(String::from_utf8_lossy(&em.encode()), String::from_utf8_lossy(c_output));
    }

    #[test]
    fn c_wire_format_interop() {
        // Verify round-trip encoding against a known B2 EM container
        let c_output = b"MID: XR88I1J160EB\r\nDate: 2009/07/25 18:17\r\nType: Private\r\nFrom: SMTP:john.wiseman@ntlworld.com\r\nTo: G8BPQ\r\nSubject: RE: RMS Test Message\r\nMbo: SMTP\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 13\r\n\r\nHello, World!";
        assert_eq!(
            Em::parse(c_output).unwrap(),
            Em {
                mid: message::Bid::new("XR88I1J160EB"),
                date: at(2009, 7, 25, 18, 17),
                msg_type: message::Type::Personal,
                from: originator("SMTP:john.wiseman@ntlworld.com"),
                to: vec![station("G8BPQ", "")],
                subject: "RE: RMS Test Message".into(),
                mbo: "SMTP".into(),
                body: b"Hello, World!".to_vec(),
                files: Vec::new(),
            }
        );
    }
}
