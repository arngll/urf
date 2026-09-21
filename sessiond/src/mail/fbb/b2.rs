// SPDX-License-Identifier: MIT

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

use crate::types::message;

/// A file entry in the B2 EM container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct File {
    /// File name.
    pub name: String,
    pub data: Vec<u8>,
}

/// Parsed B2 encapsulated message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Em {
    /// Message BID (Bulletin ID).
    pub mid: String,
    /// Date string in "YYYY/MM/DD HH:MM" format.
    pub date: String,
    /// Message type.
    pub msg_type: message::Type,
    /// Sender callsign.
    pub from: String,
    /// Destination callsign or bulletin category.
    pub to: String,
    /// Message subject.
    pub subject: String,
    /// Origin BBS callsign.
    pub mbo: String,
    pub body: Vec<u8>,
    /// File attachments (empty for plain messages).
    pub files: Vec<File>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
    #[error("invalid UTF-8: {0}")]
    Utf8(#[from] std::str::Utf8Error),
    #[error("missing Type header")]
    MissingType,
    #[error("unknown Type {0:?}")]
    UnknownType(String),
    #[error("bad Body header {0:?}")]
    BadBody(String),
    #[error("bad File header {0:?}")]
    BadFile(String),
}

/// Convert a message::Type to the B2 type string.
fn type_string(mt: message::Type) -> &'static str {
    match mt {
        message::Type::Personal => "Private",
        message::Type::Bulletin => "Bulletin",
        message::Type::Traffic => "Traffic",
    }
}

/// Parse a B2 type string to a message::Type.
fn parse_type(s: &str) -> Result<message::Type, Error> {
    match s.trim() {
        "Private" => Ok(message::Type::Personal),
        "Bulletin" => Ok(message::Type::Bulletin),
        "Traffic" => Ok(message::Type::Traffic),
        other => Err(Error::UnknownType(other.to_owned())),
    }
}

struct Entry {
    size: usize,
    name: String,
}

impl Em {
    /// Parse a B2 encapsulated message.
    ///
    /// Handles both `\r\n` (C wire format) and `\n` (legacy) line endings.
    pub(crate) fn parse(data: &[u8]) -> Result<Self, Error> {
        let text = std::str::from_utf8(data)?;

        let mut mid = String::new();
        let mut date = String::new();
        let mut msg_type = None;
        let mut from = String::new();
        let mut to = String::new();
        let mut subject = String::new();
        let mut mbo = String::new();
        let mut body_size: usize = 0;
        let mut entries = Vec::new();

        // Find the blank line that separates headers from body.
        // Support both \r\n\r\n and \n\n.
        let body_start = text
            .find("\r\n\r\n")
            .map(|pos| pos + 4)
            .or_else(|| text.find("\n\n").map(|pos| pos + 2));

        let header_text = match body_start {
            Some(start) => &text[..start],
            None => text,
        };

        for line in header_text.lines() {
            if line.is_empty() {
                continue;
            }
            if let Some(value) = line.strip_prefix("MID: ") {
                mid = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("Date: ") {
                date = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("Type: ") {
                msg_type = Some(parse_type(value)?);
            } else if let Some(value) = line.strip_prefix("From: ") {
                from = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("To: ") {
                to = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("Subject: ") {
                subject = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("Mbo: ") {
                mbo = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("Body: ") {
                body_size =
                    value.trim().parse().map_err(|_| Error::BadBody(value.trim().to_owned()))?;
            } else if let Some(value) = line.strip_prefix("File: ") {
                // File: <size> <name>
                let value = value.trim();
                let (size, name) =
                    value.split_once(' ').ok_or_else(|| Error::BadFile(value.to_owned()))?;
                let size = size.parse().map_err(|_| Error::BadFile(value.to_owned()))?;
                entries.push(Entry { size, name: name.trim().to_string() });
            }
            // Silently ignore Content-Type, Content-Transfer-Encoding, and other
            // unrecognized headers for forward compatibility.
        }

        let msg_type = msg_type.ok_or(Error::MissingType)?;

        let mut rest = match body_start {
            Some(start) if start <= data.len() => &data[start..],
            _ => &[][..],
        };
        let mut take = |size: usize| {
            let (taken, after) = rest.split_at(size.min(rest.len()));
            rest = after;
            taken.to_vec()
        };
        let body = take(body_size);
        let files = entries
            .into_iter()
            .map(|entry| File { data: take(entry.size), name: entry.name })
            .collect();

        Ok(Self { mid, date, msg_type, from, to, subject, mbo, body, files })
    }

    /// Encode a B2 encapsulated message.
    ///
    /// Returns the complete EM container bytes (headers + body + file data).
    ///
    /// Uses `\r\n` line endings and includes `Content-Type: text/plain` and
    /// `Content-Transfer-Encoding: 8bit` headers per the wire format.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push_str(&format!("MID: {}\r\n", self.mid));
        out.push_str(&format!("Date: {}\r\n", self.date));
        out.push_str(&format!("Type: {}\r\n", type_string(self.msg_type)));
        out.push_str(&format!("From: {}\r\n", self.from));
        out.push_str(&format!("To: {}\r\n", self.to));
        out.push_str(&format!("Subject: {}\r\n", self.subject));
        out.push_str(&format!("Mbo: {}\r\n", self.mbo));
        out.push_str("Content-Type: text/plain\r\n");
        out.push_str("Content-Transfer-Encoding: 8bit\r\n");
        out.push_str(&format!("Body: {}\r\n", self.body.len()));
        for file in &self.files {
            out.push_str(&format!("File: {} {}\r\n", file.data.len(), file.name));
        }
        out.push_str("\r\n");

        let mut result = out.into_bytes();
        result.extend_from_slice(&self.body);
        for file in &self.files {
            result.extend_from_slice(&file.data);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_string_roundtrip() {
        assert_eq!(type_string(message::Type::Personal), "Private");
        assert_eq!(type_string(message::Type::Bulletin), "Bulletin");
        assert_eq!(type_string(message::Type::Traffic), "Traffic");

        assert_eq!(parse_type("Private"), Ok(message::Type::Personal));
        assert_eq!(parse_type("Bulletin"), Ok(message::Type::Bulletin));
        assert_eq!(parse_type("Traffic"), Ok(message::Type::Traffic));
        assert_eq!(parse_type("Unknown"), Err(Error::UnknownType("Unknown".into())));
    }

    fn em(mid: &str, msg_type: message::Type, body: &[u8]) -> Em {
        Em {
            mid: mid.into(),
            date: "2024/01/15 14:30".into(),
            msg_type,
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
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
    fn encode_decode_roundtrip() {
        let em = em("12345_N7LEM", message::Type::Personal, b"Hello world");
        assert_eq!(Em::parse(&em.encode()), Ok(em));
    }

    #[test]
    fn encode_uses_crlf_line_endings() {
        let encoded = em("CRLF", message::Type::Personal, b"test").encode();
        let text = String::from_utf8_lossy(&encoded);

        // Every header line should end with \r\n
        assert!(text.contains("MID: CRLF\r\n"));
        assert!(text.contains("Type: Private\r\n"));
        // The blank line separator should be \r\n
        assert!(text.contains("\r\n\r\n"));
        // Should NOT contain bare \n (that is not preceded by \r)
        for (i, b) in encoded.iter().enumerate() {
            if *b == b'\n' && i > 0 {
                assert_eq!(encoded[i - 1], b'\r', "bare LF found in header at byte offset {}", i);
            }
        }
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
        em.from = "W1AW".into();
        em.to = "WX".into();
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
        let data = b"MID: SHORT\r\nType: Private\r\nBody: 10\r\n\r\nHello";
        assert_eq!(Em::parse(data).unwrap().body, b"Hello");
    }

    #[test]
    fn no_separator_means_no_body() {
        let data = b"MID: NOSEP\r\nType: Private\r\nBody: 10\r\n";
        assert_eq!(Em::parse(data).unwrap().body, b"");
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
        assert_eq!(em.mid, "BID123");
        assert_eq!(em.date, "2024/01/01 00:00");
        assert_eq!(em.body, b"foo");
    }

    #[test]
    fn parse_with_crlf_line_endings() {
        // CRLF format (C wire format) should parse correctly
        let data = b"MID: BID456\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nSubject: Test\r\nMbo: C\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 3\r\n\r\nfoo";
        let em = Em::parse(data).unwrap();
        assert_eq!(em.mid, "BID456");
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
        assert_eq!(em.mid, "OLD");
        assert_eq!(em.body, b"hi");
        assert!(em.files.is_empty());
    }

    #[test]
    fn backward_compat_no_files_crlf() {
        // Old-style EM without File: headers but with CRLF line endings
        let data = b"MID: OLD\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nSubject: Old\r\nMbo: C\r\nBody: 2\r\n\r\nhi";
        let em = Em::parse(data).unwrap();
        assert_eq!(em.mid, "OLD");
        assert_eq!(em.body, b"hi");
        assert!(em.files.is_empty());
    }

    #[test]
    fn file_offsets_after_body() {
        // Verify that file data starts exactly after body_size bytes
        let data = b"MID: OFF\r\nType: Private\r\nBody: 10\r\nFile: 3 f.bin\r\n\r\n1234567890XYZ";
        let em = Em::parse(data).unwrap();
        assert_eq!(em.body, b"1234567890");
        assert_eq!(em.files, vec![file("f.bin", b"XYZ")]);
    }

    #[test]
    fn a_missing_file_is_empty() {
        let data =
            b"MID: OFF\r\nType: Private\r\nBody: 4\r\nFile: 3 f.bin\r\nFile: 2 g.bin\r\n\r\nbodyXY";
        let em = Em::parse(data).unwrap();
        assert_eq!(em.files, vec![file("f.bin", b"XY"), file("g.bin", b"")]);
    }

    #[test]
    fn empty_body_with_attachment() {
        let mut em = em("EB", message::Type::Personal, b"");
        em.files = vec![file("data.bin", b"DATA")];
        assert_eq!(Em::parse(&em.encode()), Ok(em));
    }

    #[test]
    fn c_wire_format_interop() {
        // Verify round-trip encoding against a known B2 EM container
        let c_output = b"MID: XR88I1J160EB\r\nDate: 2009/07/25 18:17\r\nType: Private\r\nFrom: SMTP:john.wiseman@ntlworld.com\r\nTo: G8BPQ\r\nSubject: RE: RMS Test Message\r\nMbo: SMTP\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 13\r\n\r\nHello, World!";
        assert_eq!(
            Em::parse(c_output).unwrap(),
            Em {
                mid: "XR88I1J160EB".into(),
                date: "2009/07/25 18:17".into(),
                msg_type: message::Type::Personal,
                from: "SMTP:john.wiseman@ntlworld.com".into(),
                to: "G8BPQ".into(),
                subject: "RE: RMS Test Message".into(),
                mbo: "SMTP".into(),
                body: b"Hello, World!".to_vec(),
                files: Vec::new(),
            }
        );
    }
}
