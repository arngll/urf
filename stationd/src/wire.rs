// SPDX-License-Identifier: ISC

use tokio::io::{AsyncWrite, AsyncWriteExt};

/// Write `text` as a dot-stuffed multi-line reply: each line
/// CRLF-terminated, a leading `.` doubled, and a lone `.` to end it
/// (RFC 5321 section 4.5.2, RFC 1939 section 3, RFC 3977 section 3.1.1).
pub async fn write_dot_stuffed<W: AsyncWrite + Unpin>(
    w: &mut W,
    text: &str,
) -> Result<(), std::io::Error> {
    w.write_all(dot_stuffed(text).as_bytes()).await
}

/// `text` as a dot-stuffed multi-line reply, terminator included.
pub fn dot_stuffed(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for line in text.lines() {
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str(".\r\n");
    out
}

pub(crate) fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// A received line with its leading dot taken back off.
pub fn unstuffed(line: &[u8]) -> &[u8] {
    line.strip_prefix(b".").filter(|rest| !rest.is_empty()).unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leading_dot_is_doubled_and_a_lone_dot_ends_the_reply() {
        assert_eq!(dot_stuffed("hello\r\n.hidden\nplain"), "hello\r\n..hidden\r\nplain\r\n.\r\n");
        assert_eq!(dot_stuffed(""), ".\r\n");
    }

    #[test]
    fn a_leading_dot_on_a_line_with_more_is_taken_off() {
        assert_eq!(unstuffed(b"..hidden"), b".hidden");
        assert_eq!(unstuffed(b"plain"), b"plain");
        assert_eq!(unstuffed(b".one"), b"one");
        assert_eq!(unstuffed(b""), b"");
    }
}
