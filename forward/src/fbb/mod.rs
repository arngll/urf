// SPDX-License-Identifier: ISC

//! FBB (F6FBB) BBS forwarding wire protocol codec.
//!
//! Pure parsing and encoding — no I/O. The three sub-modules cover the three
//! phases of an FBB forwarding session:
//!
//! 1. **SID exchange** — system identification and capability negotiation.
//! 2. **Proposal/disposition** — `FA`/`FB` proposal lines and `FS` responses.
//! 3. **Binary transfer** — framed message data with checksums.

pub mod b2;
pub mod bodies;
pub mod lzhuf;
pub mod proposal;
pub mod sid;
pub mod transfer;

pub const BBS_IDLE_TIME: std::time::Duration = std::time::Duration::from_secs(900);
pub const HANGUP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Take the first non-empty line out of `buf`, trimmed.  A line ends in
/// CR, LF or CRLF.
///
/// Both bytes of a CRLF are removed with the line, because a binary frame
/// may follow a proposal batch directly and the frame decoder would
/// refuse a stray LF.
pub fn take_line(buf: &mut Vec<u8>) -> Option<String> {
    std::iter::from_fn(|| urf::circuit::line(buf, b"\r\n"))
        .map(|line| String::from_utf8_lossy(&line).trim().to_owned())
        .find(|line| !line.is_empty())
}

#[cfg(test)]
mod take_line_tests {
    use super::take_line;

    #[test]
    fn a_crlf_ended_line_takes_its_lf_with_it() {
        let mut buf = b"F> 5A\r\n\x01\x10title".to_vec();
        assert_eq!(take_line(&mut buf).as_deref(), Some("F> 5A"));
        assert_eq!(buf, b"\x01\x10title");
        let mut buf = b"FF\rFQ\n".to_vec();
        assert_eq!(take_line(&mut buf).as_deref(), Some("FF"));
        assert_eq!(take_line(&mut buf).as_deref(), Some("FQ"));
        assert_eq!(take_line(&mut buf), None);
        let mut buf = b"\r\n\r\nFS +\r\n".to_vec();
        assert_eq!(take_line(&mut buf).as_deref(), Some("FS +"));
        assert!(buf.is_empty());
    }
}
