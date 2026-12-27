// SPDX-License-Identifier: ISC

use bstr::ByteSlice;
use winnow::ascii::dec_uint;
use winnow::combinator::{alt, eof, terminated};
use winnow::error::ContextError;
use winnow::prelude::*;

/// Sanitize a subject line for use as a filename component.
fn sanitized(s: &[u8]) -> String {
    s.chars()
        .map(
            |c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' },
        )
        .take(60)
        .collect()
}

/// Build a virtual filename from a message's number and its header.
pub fn name(number: crate::message::Number, hdr: &crate::message::Header) -> String {
    let subj = sanitized(&hdr.subject);
    format!("{number}_{}.txt", if subj.is_empty() { "untitled" } else { &subj })
}

/// Parse a message number from a virtual filename like "42_subject.txt".
pub fn number(filename: impl AsRef<[u8]>) -> Option<crate::message::Number> {
    let mut input = filename.as_ref();
    terminated(dec_uint::<_, u32, ContextError>, alt((b'_'.void(), eof.void())))
        .parse_next(&mut input)
        .ok()
        .and_then(crate::message::Number::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message;

    #[test]
    fn number_valid() {
        assert_eq!(number("42_hello_world.txt"), message::Number::new(42));
        assert_eq!(number("42"), message::Number::new(42));
        assert_eq!(number(b"42_Tr\xE8s.txt"), message::Number::new(42));
        assert_eq!(number(b"42\xE8"), None);
    }

    #[test]
    fn number_no_underscore() {
        assert_eq!(number("nodigits.txt"), None);
    }

    #[test]
    fn number_zero() {
        assert_eq!(number("0_zero.txt"), None);
    }

    #[test]
    fn sanitize_strips_special() {
        assert_eq!(sanitized(b"Hello World!"), "Hello_World_");
        assert_eq!(sanitized(b"test/path"), "test_path");
        assert_eq!(sanitized(b"Tr\xE8s bien"), "Tr_s_bien");
    }

    #[test]
    fn name_format() {
        let hdr = crate::message::Header {
            id: crate::message::Id(1042),
            subject: "Weather Report".into(),
            ..test_header()
        };
        assert_eq!(name(message::Number::new(42).unwrap(), &hdr), "42_Weather_Report.txt");
    }

    #[test]
    fn name_empty_subject() {
        let hdr = crate::message::Header {
            id: crate::message::Id(1),
            subject: "".into(),
            ..test_header()
        };
        assert_eq!(name(message::Number::FIRST, &hdr), "1_untitled.txt");
    }

    fn test_header() -> crate::message::Header {
        let mut header = crate::message::testing::header(
            1,
            crate::message::Type::Personal,
            "N7LEM",
            "VK2DOT",
            "Test",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        header.body_length = 100;
        header
    }
}
