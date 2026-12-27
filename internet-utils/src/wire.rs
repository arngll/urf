// SPDX-License-Identifier: ISC

use bstr::ByteSlice as _;
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// Write `text` as a dot-stuffed multi-line reply: each line
/// CRLF-terminated, a leading `.` doubled, and a lone `.` to end it
/// (RFC 5321 section 4.5.2, RFC 1939 section 3, RFC 3977 section 3.1.1).
pub async fn write_dot_stuffed<W: AsyncWrite + Unpin>(
    w: &mut W,
    text: &[u8],
) -> Result<(), std::io::Error> {
    w.write_all(&dot_stuffed(text)).await
}

/// `text` as a dot-stuffed multi-line reply, terminator included.
pub fn dot_stuffed(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 8);
    for line in text.lines() {
        if line.starts_with(b".") {
            out.push(b'.');
        }
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b".\r\n");
    out
}

pub fn crlf(text: &[u8]) -> Vec<u8> {
    text.replace("\r\n", "\n").replace("\n", "\r\n")
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the message is too large")]
pub struct TooLarge;

#[derive(Debug, PartialEq)]
pub struct IncomingMessage {
    largest: usize,
    kept: Result<Vec<u8>, TooLarge>,
}

impl IncomingMessage {
    pub fn new(largest: usize) -> Self {
        Self { largest, kept: Ok(Vec::new()) }
    }

    pub fn push(&mut self, line: &[u8]) {
        let Ok(kept) = &mut self.kept else { return };
        kept.extend_from_slice(unstuffed(line));
        kept.extend_from_slice(b"\r\n");
        if kept.len() > self.largest {
            self.kept = Err(TooLarge);
        }
    }

    pub fn finish(self) -> Result<Vec<u8>, TooLarge> {
        let mut message = self.kept?;
        message.truncate(message.len().saturating_sub(b"\r\n".len()));
        Ok(message)
    }
}

/// A received line with its leading dot taken back off.
fn unstuffed(line: &[u8]) -> &[u8] {
    line.strip_prefix(b".").filter(|rest| !rest.is_empty()).unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leading_dot_is_doubled_and_a_lone_dot_ends_the_reply() {
        assert_eq!(dot_stuffed(b"hello\r\n.hidden\nplain"), b"hello\r\n..hidden\r\nplain\r\n.\r\n");
        assert_eq!(dot_stuffed(b""), b".\r\n");
    }

    #[test]
    fn a_reply_keeps_the_octets_that_are_not_utf_8() {
        assert_eq!(dot_stuffed(b"Tr\xE8s\n.bien"), b"Tr\xE8s\r\n..bien\r\n.\r\n");
        assert_eq!(crlf(b"Tr\xE8s\nbien\r\n"), b"Tr\xE8s\r\nbien\r\n");
    }

    #[test]
    fn a_leading_dot_on_a_line_with_more_is_taken_off() {
        assert_eq!(unstuffed(b"..hidden"), b".hidden");
        assert_eq!(unstuffed(b"plain"), b"plain");
        assert_eq!(unstuffed(b".one"), b"one");
        assert_eq!(unstuffed(b""), b"");
    }

    #[test]
    fn a_message_is_its_lines_unstuffed_with_a_line_break_between_each_two() {
        let mut message = IncomingMessage::new(100);
        for line in [b"Subject: Dots".as_slice(), b"", b"..hidden", b"caf\xe9"] {
            message.push(line);
        }
        assert_eq!(message.finish().unwrap(), b"Subject: Dots\r\n\r\n.hidden\r\ncaf\xe9");
        assert_eq!(IncomingMessage::new(100).finish().unwrap(), b"");
    }

    #[test]
    fn a_message_of_the_largest_size_is_whole_and_one_octet_more_is_too_large() {
        let mut largest = IncomingMessage::new(11);
        largest.push(b"one");
        largest.push(b"..x");
        largest.push(b"");
        assert_eq!(largest.finish().unwrap(), b"one\r\n.x\r\n");
        let mut larger = IncomingMessage::new(11);
        larger.push(b"one");
        larger.push(b"..xy");
        larger.push(b"");
        assert_eq!(larger.finish(), Err(TooLarge));
    }

    #[test]
    fn a_message_that_is_too_large_stays_so_whatever_follows() {
        let mut message = IncomingMessage::new(5);
        message.push(b"four");
        message.push(b"one");
        assert_eq!(message.finish(), Err(TooLarge));
    }
}
