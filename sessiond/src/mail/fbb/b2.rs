// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! B2 (Winlink) encapsulated message (EM) container codec.
//!
//! A B2 message wraps the original message in a MIME-like container with
//! headers (MID, Date, Type, From, To, Subject, Mbo, Content-Type,
//! Content-Transfer-Encoding, Body) followed by the actual message body.
//! The entire container is then LZMA-compressed for transfer.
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
#[derive(Debug, Clone, PartialEq)]
pub struct B2FileEntry {
    /// File size in bytes.
    pub size: usize,
    /// File name.
    pub name: String,
}

/// Parsed B2 encapsulated message header.
#[derive(Debug, Clone, PartialEq)]
pub struct B2Header {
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
    /// Body size in bytes.
    pub body_size: usize,
    /// File attachments (empty for plain messages).
    pub files: Vec<B2FileEntry>,
}

/// Convert a message::Type to the B2 type string.
pub fn b2_type_string(mt: message::Type) -> &'static str {
    match mt {
        message::Type::Personal => "Private",
        message::Type::Bulletin => "Bulletin",
        message::Type::Traffic => "Traffic",
    }
}

/// Parse a B2 type string to a message::Type.
pub fn parse_b2_type(s: &str) -> Option<message::Type> {
    match s.trim() {
        "Private" => Some(message::Type::Personal),
        "Bulletin" => Some(message::Type::Bulletin),
        "Traffic" => Some(message::Type::Traffic),
        _ => None,
    }
}

/// Parse a B2 encapsulated message.
///
/// Returns the parsed header, body bytes, and file attachment data.
/// File data is returned as a Vec of byte vectors, one per `File:` header.
///
/// Handles both `\r\n` (C wire format) and `\n` (legacy) line endings.
#[allow(clippy::type_complexity)]
pub fn parse_b2_message(data: &[u8]) -> Result<(B2Header, Vec<u8>, Vec<Vec<u8>>), String> {
    let text = std::str::from_utf8(data).map_err(|e| format!("invalid UTF-8: {e}"))?;

    let mut mid = String::new();
    let mut date = String::new();
    let mut msg_type = None;
    let mut from = String::new();
    let mut to = String::new();
    let mut subject = String::new();
    let mut mbo = String::new();
    let mut body_size: usize = 0;
    let mut files = Vec::new();
    let mut body_start = 0;

    // Find the blank line that separates headers from body.
    // Support both \r\n\r\n and \n\n.
    if let Some(pos) = text.find("\r\n\r\n") {
        body_start = pos + 4;
    } else if let Some(pos) = text.find("\n\n") {
        body_start = pos + 2;
    }

    let header_text = if body_start > 0 { &text[..body_start] } else { text };

    for line in header_text.lines() {
        if line.is_empty() {
            continue;
        }
        if let Some(value) = line.strip_prefix("MID: ") {
            mid = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("Date: ") {
            date = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("Type: ") {
            msg_type = parse_b2_type(value);
        } else if let Some(value) = line.strip_prefix("From: ") {
            from = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("To: ") {
            to = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("Subject: ") {
            subject = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("Mbo: ") {
            mbo = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("Body: ") {
            body_size = value.trim().parse().unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("File: ") {
            // File: <size> <name>
            let value = value.trim();
            if let Some(space_pos) = value.find(' ') {
                let size: usize = value[..space_pos].parse().unwrap_or(0);
                let name = value[space_pos + 1..].trim().to_string();
                files.push(B2FileEntry { size, name });
            }
        }
        // Silently ignore Content-Type, Content-Transfer-Encoding, and other
        // unrecognised headers for forward compatibility.
    }

    let msg_type = msg_type.ok_or_else(|| "missing Type header".to_string())?;

    // Extract body
    let body = if body_start > 0 && body_start <= data.len() {
        let end = (body_start + body_size).min(data.len());
        data[body_start..end].to_vec()
    } else {
        Vec::new()
    };

    // Extract file data sequentially after the body
    let mut file_data = Vec::new();
    let mut file_offset = body_start + body_size;
    for file in &files {
        if file_offset < data.len() {
            let end = (file_offset + file.size).min(data.len());
            file_data.push(data[file_offset..end].to_vec());
            file_offset = end;
        } else {
            file_data.push(Vec::new());
        }
    }

    Ok((
        B2Header { mid, date, msg_type, from, to, subject, mbo, body_size, files },
        body,
        file_data,
    ))
}

/// Encode a B2 encapsulated message.
///
/// Returns the complete EM container bytes (headers + body + file data).
///
/// Uses `\r\n` line endings and includes `Content-Type: text/plain` and
/// `Content-Transfer-Encoding: 8bit` headers per the wire format.
pub fn encode_b2_message(header: &B2Header, body: &[u8], file_data: &[Vec<u8>]) -> Vec<u8> {
    let mut out = String::new();
    out.push_str(&format!("MID: {}\r\n", header.mid));
    out.push_str(&format!("Date: {}\r\n", header.date));
    out.push_str(&format!("Type: {}\r\n", b2_type_string(header.msg_type)));
    out.push_str(&format!("From: {}\r\n", header.from));
    out.push_str(&format!("To: {}\r\n", header.to));
    out.push_str(&format!("Subject: {}\r\n", header.subject));
    out.push_str(&format!("Mbo: {}\r\n", header.mbo));
    out.push_str("Content-Type: text/plain\r\n");
    out.push_str("Content-Transfer-Encoding: 8bit\r\n");
    out.push_str(&format!("Body: {}\r\n", body.len()));
    for file in &header.files {
        out.push_str(&format!("File: {} {}\r\n", file.size, file.name));
    }
    out.push_str("\r\n");

    let mut result = out.into_bytes();
    result.extend_from_slice(body);

    // Append file data sequentially
    for data in file_data {
        result.extend_from_slice(data);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_string_roundtrip() {
        assert_eq!(b2_type_string(message::Type::Personal), "Private");
        assert_eq!(b2_type_string(message::Type::Bulletin), "Bulletin");
        assert_eq!(b2_type_string(message::Type::Traffic), "Traffic");

        assert_eq!(parse_b2_type("Private"), Some(message::Type::Personal));
        assert_eq!(parse_b2_type("Bulletin"), Some(message::Type::Bulletin));
        assert_eq!(parse_b2_type("Traffic"), Some(message::Type::Traffic));
        assert_eq!(parse_b2_type("Unknown"), None);
    }

    fn make_header(mid: &str, msg_type: message::Type) -> B2Header {
        B2Header {
            mid: mid.into(),
            date: "2024/01/15 14:30".into(),
            msg_type,
            from: "N7LEM".into(),
            to: "VK2DOT".into(),
            subject: "Test Message".into(),
            mbo: "RELAY".into(),
            body_size: 0,
            files: Vec::new(),
        }
    }

    #[test]
    fn encode_decode_roundtrip() {
        let header = make_header("12345_N7LEM", message::Type::Personal);
        let body = b"Hello world";

        let encoded = encode_b2_message(&header, body, &[]);
        let (parsed_header, parsed_body, parsed_files) = parse_b2_message(&encoded).unwrap();

        assert_eq!(parsed_header.mid, "12345_N7LEM");
        assert_eq!(parsed_header.date, "2024/01/15 14:30");
        assert_eq!(parsed_header.msg_type, message::Type::Personal);
        assert_eq!(parsed_header.from, "N7LEM");
        assert_eq!(parsed_header.to, "VK2DOT");
        assert_eq!(parsed_header.subject, "Test Message");
        assert_eq!(parsed_header.mbo, "RELAY");
        assert_eq!(parsed_body, body);
        assert!(parsed_files.is_empty());
        assert!(parsed_header.files.is_empty());
    }

    #[test]
    fn encode_uses_crlf_line_endings() {
        let header = make_header("CRLF", message::Type::Personal);
        let encoded = encode_b2_message(&header, b"test", &[]);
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
    fn encode_includes_content_type_headers() {
        let header = make_header("CT", message::Type::Personal);
        let encoded = encode_b2_message(&header, b"body", &[]);
        let text = String::from_utf8_lossy(&encoded);

        assert!(text.contains("Content-Type: text/plain\r\n"), "missing Content-Type header");
        assert!(
            text.contains("Content-Transfer-Encoding: 8bit\r\n"),
            "missing Content-Transfer-Encoding header"
        );
    }

    #[test]
    fn parse_missing_type_error() {
        let data = b"MID: BID123\r\nFrom: N7LEM\r\n\r\nbody";
        let result = parse_b2_message(data);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("missing Type"));
    }

    #[test]
    fn parse_bulletin() {
        let mut header = make_header("WX_W1AW", message::Type::Bulletin);
        header.from = "W1AW".into();
        header.to = "WX".into();
        header.subject = "Weather Report".into();
        header.mbo = "ARRL".into();
        let body = b"rain";
        let encoded = encode_b2_message(&header, body, &[]);
        let (h, b, _) = parse_b2_message(&encoded).unwrap();
        assert_eq!(h.msg_type, message::Type::Bulletin);
        assert_eq!(h.to, "WX");
        assert_eq!(b, b"rain");
    }

    #[test]
    fn empty_body() {
        let header = make_header("EMPTY", message::Type::Personal);
        let encoded = encode_b2_message(&header, b"", &[]);
        let (_, body, _) = parse_b2_message(&encoded).unwrap();
        assert!(body.is_empty());
    }

    #[test]
    fn body_extraction_respects_size() {
        let header = make_header("SIZE", message::Type::Personal);
        // Body is "Hello" (5 bytes)
        let mut encoded = encode_b2_message(&header, b"Hello", &[]);
        encoded.extend_from_slice(b" World"); // Extra data after body

        let (h, body, _) = parse_b2_message(&encoded).unwrap();
        assert_eq!(h.body_size, 5);
        assert_eq!(body, b"Hello");
    }

    #[test]
    fn traffic_type() {
        let header = make_header("NTS1", message::Type::Traffic);
        let encoded = encode_b2_message(&header, b"data", &[]);
        let (h, _, _) = parse_b2_message(&encoded).unwrap();
        assert_eq!(h.msg_type, message::Type::Traffic);
    }

    #[test]
    fn parse_with_extra_whitespace_lf() {
        // Legacy LF-only format should still parse
        let data = b"MID: BID123 \nDate: 2024/01/01 00:00 \nType: Private\nFrom: A\nTo: B\nSubject: Test\nMbo: C\nBody: 3\n\nfoo";
        let (h, body, _) = parse_b2_message(data).unwrap();
        assert_eq!(h.mid, "BID123");
        assert_eq!(body, b"foo");
    }

    #[test]
    fn parse_with_crlf_line_endings() {
        // CRLF format (C wire format) should parse correctly
        let data = b"MID: BID456\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nSubject: Test\r\nMbo: C\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 3\r\n\r\nfoo";
        let (h, body, _) = parse_b2_message(data).unwrap();
        assert_eq!(h.mid, "BID456");
        assert_eq!(body, b"foo");
    }

    #[test]
    fn multiline_not_in_subject() {
        let header = make_header("ML", message::Type::Personal);
        let encoded = encode_b2_message(&header, b"body", &[]);
        let (h, _, _) = parse_b2_message(&encoded).unwrap();
        assert_eq!(h.subject, "Test Message");
    }

    // --- Attachment tests ---

    #[test]
    fn encode_decode_one_attachment() {
        let mut header = make_header("ATT1", message::Type::Personal);
        header.files = vec![B2FileEntry { size: 5, name: "doc.txt".into() }];
        let body = b"Hello";
        let file_data = vec![b"ABCDE".to_vec()];

        let encoded = encode_b2_message(&header, body, &file_data);
        let (h, b, files) = parse_b2_message(&encoded).unwrap();

        assert_eq!(h.files.len(), 1);
        assert_eq!(h.files[0].name, "doc.txt");
        assert_eq!(h.files[0].size, 5);
        assert_eq!(b, b"Hello");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0], b"ABCDE");
    }

    #[test]
    fn encode_decode_multiple_attachments() {
        let mut header = make_header("ATT2", message::Type::Personal);
        header.files = vec![
            B2FileEntry { size: 3, name: "a.bin".into() },
            B2FileEntry { size: 4, name: "b.txt".into() },
            B2FileEntry { size: 2, name: "c.dat".into() },
        ];
        let body = b"body text";
        let file_data = vec![b"AAA".to_vec(), b"BBBB".to_vec(), b"CC".to_vec()];

        let encoded = encode_b2_message(&header, body, &file_data);
        let (h, b, files) = parse_b2_message(&encoded).unwrap();

        assert_eq!(b, b"body text");
        assert_eq!(h.files.len(), 3);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0], b"AAA");
        assert_eq!(files[1], b"BBBB");
        assert_eq!(files[2], b"CC");
        assert_eq!(h.files[0].name, "a.bin");
        assert_eq!(h.files[1].name, "b.txt");
        assert_eq!(h.files[2].name, "c.dat");
    }

    #[test]
    fn backward_compat_no_files_lf() {
        // Old-style EM without File: headers and LF line endings should parse fine
        let data = b"MID: OLD\nDate: 2024/01/01 00:00\nType: Private\nFrom: A\nTo: B\nSubject: Old\nMbo: C\nBody: 2\n\nhi";
        let (h, body, files) = parse_b2_message(data).unwrap();
        assert_eq!(h.mid, "OLD");
        assert_eq!(body, b"hi");
        assert!(h.files.is_empty());
        assert!(files.is_empty());
    }

    #[test]
    fn backward_compat_no_files_crlf() {
        // Old-style EM without File: headers but with CRLF line endings
        let data = b"MID: OLD\r\nDate: 2024/01/01 00:00\r\nType: Private\r\nFrom: A\r\nTo: B\r\nSubject: Old\r\nMbo: C\r\nBody: 2\r\n\r\nhi";
        let (h, body, files) = parse_b2_message(data).unwrap();
        assert_eq!(h.mid, "OLD");
        assert_eq!(body, b"hi");
        assert!(h.files.is_empty());
        assert!(files.is_empty());
    }

    #[test]
    fn file_offsets_after_body() {
        // Verify that file data starts exactly after body_size bytes
        let mut header = make_header("OFF", message::Type::Personal);
        header.files = vec![B2FileEntry { size: 3, name: "f.bin".into() }];
        let body = b"1234567890"; // 10 bytes
        let file_data = vec![b"XYZ".to_vec()];

        let encoded = encode_b2_message(&header, body, &file_data);
        let (_, b, files) = parse_b2_message(&encoded).unwrap();

        assert_eq!(b, b"1234567890");
        assert_eq!(files[0], b"XYZ");
    }

    #[test]
    fn roundtrip_body_and_files() {
        let mut header = make_header("RT", message::Type::Bulletin);
        header.to = "WX".into();
        header.files = vec![B2FileEntry { size: 6, name: "image.jpg".into() }];
        let body = b"Weather report body";
        let file_data = vec![b"JFIFHD".to_vec()];

        let encoded = encode_b2_message(&header, body, &file_data);
        let (h, b, files) = parse_b2_message(&encoded).unwrap();

        assert_eq!(h.msg_type, message::Type::Bulletin);
        assert_eq!(h.to, "WX");
        assert_eq!(b, body.as_slice());
        assert_eq!(files[0], b"JFIFHD");
        assert_eq!(h.files[0].name, "image.jpg");
        assert_eq!(h.files[0].size, 6);
    }

    #[test]
    fn empty_body_with_attachment() {
        let mut header = make_header("EB", message::Type::Personal);
        header.files = vec![B2FileEntry { size: 4, name: "data.bin".into() }];

        let encoded = encode_b2_message(&header, b"", &[b"DATA".to_vec()]);
        let (h, body, files) = parse_b2_message(&encoded).unwrap();

        assert!(body.is_empty());
        assert_eq!(h.body_size, 0);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0], b"DATA");
    }

    #[test]
    fn c_wire_format_interop() {
        // Verify round-trip encoding against a known B2 EM container
        let c_output = b"MID: XR88I1J160EB\r\nDate: 2009/07/25 18:17\r\nType: Private\r\nFrom: SMTP:john.wiseman@ntlworld.com\r\nTo: G8BPQ\r\nSubject: RE: RMS Test Message\r\nMbo: SMTP\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: 8bit\r\nBody: 13\r\n\r\nHello, World!";
        let (h, body, _) = parse_b2_message(c_output).unwrap();
        assert_eq!(h.mid, "XR88I1J160EB");
        assert_eq!(h.msg_type, message::Type::Personal);
        assert_eq!(h.from, "SMTP:john.wiseman@ntlworld.com");
        assert_eq!(h.to, "G8BPQ");
        assert_eq!(h.subject, "RE: RMS Test Message");
        assert_eq!(h.mbo, "SMTP");
        assert_eq!(h.body_size, 13);
        assert_eq!(body, b"Hello, World!");
    }
}
