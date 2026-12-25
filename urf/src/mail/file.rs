// SPDX-License-Identifier: ISC

use winnow::ascii::dec_uint;
use winnow::combinator::{alt, eof, terminated};
use winnow::error::ContextError;
use winnow::prelude::*;

/// Sanitize a subject line for use as a filename component.
fn sanitized(s: &str) -> String {
    s.chars()
        .map(
            |c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' },
        )
        .take(60)
        .collect()
}

/// Build a virtual filename from a message's number and its header.
pub fn name(number: crate::types::message::Number, hdr: &crate::types::message::Header) -> String {
    let subj = sanitized(&hdr.subject);
    format!("{number}_{}.txt", if subj.is_empty() { "untitled" } else { &subj })
}

/// Parse a message number from a virtual filename like "42_subject.txt".
pub fn number(filename: &str) -> Option<crate::types::message::Number> {
    let mut input = filename;
    terminated(dec_uint::<_, u32, ContextError>, alt(('_'.void(), eof.void())))
        .parse_next(&mut input)
        .ok()
        .and_then(crate::types::message::Number::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message;

    #[test]
    fn number_valid() {
        assert_eq!(number("42_hello_world.txt"), message::Number::new(42));
        assert_eq!(number("42"), message::Number::new(42));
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
        assert_eq!(sanitized("Hello World!"), "Hello_World_");
        assert_eq!(sanitized("test/path"), "test_path");
    }

    #[test]
    fn name_format() {
        let hdr = crate::types::message::Header {
            id: crate::types::message::Id(1042),
            subject: "Weather Report".into(),
            ..test_header()
        };
        assert_eq!(name(message::Number::new(42).unwrap(), &hdr), "42_Weather_Report.txt");
    }

    #[test]
    fn name_empty_subject() {
        let hdr = crate::types::message::Header {
            id: crate::types::message::Id(1),
            subject: String::new(),
            ..test_header()
        };
        assert_eq!(name(message::Number::FIRST, &hdr), "1_untitled.txt");
    }

    fn test_header() -> crate::types::message::Header {
        let mut header = crate::types::message::testing::header(
            1,
            crate::types::message::Type::Personal,
            "N7LEM",
            "VK2DOT",
            "Test",
            jiff::Timestamp::constant(1_700_000_000, 0),
        );
        header.body_length = 100;
        header
    }
}
