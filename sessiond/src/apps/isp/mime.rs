// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! MIME multipart encoding and decoding.

/// A decoded MIME part.
#[derive(Debug, Clone)]
pub struct MimePart {
    pub content_type: String,
    pub filename: Option<String>,
    pub encoding: String,
    pub data: Vec<u8>,
}

/// Generate a random MIME boundary string.
pub fn generate_boundary() -> String {
    use std::time::SystemTime;
    let ts =
        SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("----=_ubpq_{ts:016x}")
}

/// Encode a multipart MIME message with body text and optional attachments.
///
/// Returns `(boundary, full_body)`.
pub fn encode_multipart(body: &str, attachments: &[(String, Vec<u8>)]) -> (String, String) {
    let boundary = generate_boundary();
    let mut out = String::new();

    // Text part
    out.push_str(&format!("--{boundary}\r\n"));
    out.push_str("Content-Type: text/plain; charset=UTF-8\r\n");
    out.push_str("Content-Transfer-Encoding: 7bit\r\n\r\n");
    out.push_str(body);
    out.push_str("\r\n");

    // Attachment parts
    for (filename, data) in attachments {
        out.push_str(&format!("--{boundary}\r\n"));
        out.push_str(&format!("Content-Type: application/octet-stream; name=\"{filename}\"\r\n"));
        out.push_str(&format!("Content-Disposition: attachment; filename=\"{filename}\"\r\n"));
        out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
        // Encode in 76-char lines per RFC 2045
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(data);
        for chunk in b64.as_bytes().chunks(76) {
            out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
            out.push_str("\r\n");
        }
    }

    out.push_str(&format!("--{boundary}--\r\n"));
    (boundary, out)
}

/// Decode a multipart MIME message into parts.
pub fn decode_multipart(data: &str, boundary: &str) -> Vec<MimePart> {
    let mut parts = Vec::new();
    let delimiter = format!("--{boundary}");

    let sections: Vec<&str> = data.split(&delimiter).collect();

    for section in sections.iter().skip(1) {
        // Skip the end delimiter marker
        if section.trim_start().starts_with("--") {
            continue;
        }

        let section = section.trim_start_matches("\r\n").trim_end_matches("\r\n");

        // Split headers from body at blank line
        let (headers_str, body_str) = if let Some(pos) = section.find("\r\n\r\n") {
            (&section[..pos], &section[pos + 4..])
        } else if let Some(pos) = section.find("\n\n") {
            (&section[..pos], &section[pos + 2..])
        } else {
            continue;
        };

        let mut content_type = String::from("text/plain");
        let mut filename = None;
        let mut encoding = String::from("7bit");

        for line in headers_str.lines() {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("content-type:") {
                content_type = line[13..].trim().to_string();
                if let Some(name_pos) = lower.find("name=") {
                    let rest = &line[name_pos + 5..];
                    let name = rest
                        .trim_matches('"')
                        .trim_matches('\'')
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim_matches('"');
                    filename = Some(name.to_string());
                }
            } else if lower.starts_with("content-transfer-encoding:") {
                encoding = line[26..].trim().to_ascii_lowercase();
            } else if lower.starts_with("content-disposition:")
                && let Some(fn_pos) = lower.find("filename=")
            {
                let rest = &line[fn_pos + 9..];
                let name = rest
                    .trim_matches('"')
                    .trim_matches('\'')
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim_matches('"');
                filename = Some(name.to_string());
            }
        }

        let data = match encoding.as_str() {
            "base64" => {
                use base64::Engine;
                let clean: String = body_str.chars().filter(|c| !c.is_whitespace()).collect();
                base64::engine::general_purpose::STANDARD.decode(&clean).unwrap_or_default()
            }
            "quoted-printable" => decode_quoted_printable(body_str),
            _ => body_str.as_bytes().to_vec(),
        };

        parts.push(MimePart { content_type, filename, encoding, data });
    }

    parts
}

/// Decode quoted-printable encoding.
fn decode_quoted_printable(input: &str) -> Vec<u8> {
    let mut result = Vec::new();
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '=' {
            let next1 = chars.peek().copied();
            let next2 = {
                let mut lookahead = chars.clone();
                lookahead.next();
                lookahead.next()
            };
            match (next1, next2) {
                (Some('\r'), _) => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                (Some('\n'), _) => {
                    chars.next();
                }
                (Some(h1), Some(h2)) if h1.is_ascii_hexdigit() && h2.is_ascii_hexdigit() => {
                    let hex = format!("{h1}{h2}");
                    if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                        result.push(byte);
                    }
                    chars.next();
                    chars.next();
                }
                _ => result.push(b'='),
            }
        } else {
            let mut buf = [0u8; 4];
            let bytes = ch.encode_utf8(&mut buf);
            result.extend_from_slice(bytes.as_bytes());
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_simple() {
        let (boundary, body) = encode_multipart("Hello world", &[]);
        assert!(body.contains("Hello world"));
        assert!(body.contains(&format!("--{boundary}")));
        assert!(body.contains(&format!("--{boundary}--")));
    }

    #[test]
    fn encode_with_attachment() {
        let (boundary, body) = encode_multipart("text", &[("test.bin".into(), vec![1, 2, 3])]);
        assert!(body.contains("test.bin"));
        assert!(body.contains("base64"));
        assert!(body.contains(&format!("--{boundary}--")));
    }

    #[test]
    fn decode_simple() {
        let boundary = "TESTBOUND";
        let data =
            format!("--{boundary}\r\nContent-Type: text/plain\r\n\r\nHello\r\n--{boundary}--\r\n");
        let parts = decode_multipart(&data, boundary);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].data, b"Hello");
    }

    #[test]
    fn decode_base64_attachment() {
        let boundary = "TESTBOUND";
        let data = format!(
            "--{boundary}\r\n\
             Content-Type: application/octet-stream; name=\"f.bin\"\r\n\
             Content-Transfer-Encoding: base64\r\n\
             \r\n\
             AQID\r\n\
             --{boundary}--\r\n"
        );
        let parts = decode_multipart(&data, boundary);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].data, vec![1, 2, 3]);
        assert_eq!(parts[0].filename.as_deref(), Some("f.bin"));
    }

    #[test]
    fn decode_quoted_printable_basic() {
        let decoded = decode_quoted_printable("Hello=20World");
        assert_eq!(decoded, b"Hello World");
    }

    #[test]
    fn decode_quoted_printable_soft_break() {
        let decoded = decode_quoted_printable("Hello=\r\nWorld");
        assert_eq!(decoded, b"HelloWorld");
    }

    #[test]
    fn roundtrip_multipart() {
        let attachments = vec![("data.txt".into(), b"file content".to_vec())];
        let (boundary, encoded) = encode_multipart("body text", &attachments);
        let parts = decode_multipart(&encoded, &boundary);
        assert!(parts.len() >= 2);
        assert_eq!(parts[0].data, b"body text");
    }

    #[test]
    fn boundary_uniqueness() {
        let b1 = generate_boundary();
        std::thread::sleep(std::time::Duration::from_millis(1));
        let b2 = generate_boundary();
        assert_ne!(b1, b2);
    }
}
