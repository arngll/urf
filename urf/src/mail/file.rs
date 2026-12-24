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

/// Build a virtual filename from a message header.
pub fn name(hdr: &crate::types::message::Header) -> String {
    let subj = sanitized(&hdr.subject);
    format!("{}_{}.txt", hdr.id, if subj.is_empty() { "untitled" } else { &subj })
}

/// Parse a message ID from a virtual filename like "42_subject.txt".
pub fn id(filename: &str) -> Option<crate::types::message::Id> {
    let mut input = filename;
    terminated(dec_uint::<_, u32, ContextError>, alt(('_'.void(), eof.void())))
        .parse_next(&mut input)
        .ok()
        .map(crate::types::message::Id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_valid() {
        assert_eq!(id("42_hello_world.txt"), Some(crate::types::message::Id(42)));
    }

    #[test]
    fn id_no_underscore() {
        assert_eq!(id("nodigits.txt"), None);
    }

    #[test]
    fn id_zero() {
        assert_eq!(id("0_zero.txt"), Some(crate::types::message::Id(0)));
    }

    #[test]
    fn sanitize_strips_special() {
        assert_eq!(sanitized("Hello World!"), "Hello_World_");
        assert_eq!(sanitized("test/path"), "test_path");
    }

    #[test]
    fn name_format() {
        let hdr = crate::types::message::Header {
            id: crate::types::message::Id(42),
            subject: "Weather Report".into(),
            ..test_header()
        };
        assert_eq!(name(&hdr), "42_Weather_Report.txt");
    }

    #[test]
    fn name_empty_subject() {
        let hdr = crate::types::message::Header {
            id: crate::types::message::Id(1),
            subject: String::new(),
            ..test_header()
        };
        assert_eq!(name(&hdr), "1_untitled.txt");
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
