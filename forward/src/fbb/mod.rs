// SPDX-License-Identifier: ISC

//! FBB (F6FBB) BBS forwarding wire protocol codec.
//!
//! Pure parsing and encoding — no I/O. The three sub-modules cover the three
//! phases of an FBB forwarding session:
//!
//! 1. **SID exchange** — system identification and capability negotiation.
//! 2. **Proposal/disposition** — `FA`/`FB` proposal lines and `FS` responses.
//! 3. **Binary transfer** — framed message data with checksums.

use bstr::{BStr, BString, ByteSlice};

pub mod b2;
pub mod bodies;
pub mod lzhuf;
pub mod proposal;
pub mod sid;
pub mod transfer;

pub const BBS_IDLE_TIME: std::time::Duration = std::time::Duration::from_secs(900);
pub const HANGUP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line(BString);

impl Line {
    pub fn new(octets: impl Into<Vec<u8>>) -> Self {
        Self(octets.into().into())
    }

    pub fn octets(&self) -> &[u8] {
        &self.0
    }

    pub fn text(&self) -> &BStr {
        self.0.trim_ascii().as_bstr()
    }
}

const LONGEST_LINE: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a line is longer than {LONGEST_LINE} octets")]
pub struct LineTooLong;

/// Take the first non-empty line out of `buf`.  A line ends in
/// CR, LF or CRLF.
///
/// Both bytes of a CRLF are removed with the line, because a binary frame
/// may follow a proposal batch directly and the frame decoder would
/// refuse a stray LF.
pub fn take_line(buf: &mut Vec<u8>) -> Result<Option<Line>, LineTooLong> {
    let line = std::iter::from_fn(|| urf::circuit::line(buf, b"\r\n"))
        .map(Line::new)
        .find(|line| !line.text().is_empty());
    let held = line.as_ref().map_or(buf.len(), |line| line.octets().len());
    if held > LONGEST_LINE { Err(LineTooLong) } else { Ok(line) }
}

#[cfg(test)]
mod take_line_tests {
    use super::{Line, LineTooLong, take_line};

    #[test]
    fn a_crlf_ended_line_takes_its_lf_with_it() {
        let mut buf = b"F> 5A\r\n\x01\x10title".to_vec();
        assert_eq!(take_line(&mut buf), Ok(Some(Line::new("F> 5A"))));
        assert_eq!(buf, b"\x01\x10title");
        let mut buf = b"FF\rFQ\n".to_vec();
        assert_eq!(take_line(&mut buf), Ok(Some(Line::new("FF"))));
        assert_eq!(take_line(&mut buf), Ok(Some(Line::new("FQ"))));
        assert_eq!(take_line(&mut buf), Ok(None));
        let mut buf = b"\r\n\r\nFS +\r\n".to_vec();
        assert_eq!(take_line(&mut buf), Ok(Some(Line::new("FS +"))));
        assert!(buf.is_empty());
    }

    #[test]
    fn a_line_holds_1024_octets_and_no_more() {
        let longest = [b'a'; 1024];
        assert_eq!(take_line(&mut longest.to_vec()), Ok(None));
        let mut ended = [&longest[..], b"\r"].concat();
        assert_eq!(take_line(&mut ended), Ok(Some(Line::new(longest))));
        let longer = [b'a'; 1025];
        assert_eq!(take_line(&mut longer.to_vec()), Err(LineTooLong));
        assert_eq!(take_line(&mut [&longer[..], b"\r"].concat()), Err(LineTooLong));
        assert_eq!(LineTooLong.to_string(), "a line is longer than 1024 octets");
    }
}
