// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! FBB (F6FBB) BBS forwarding wire protocol codec.
//!
//! Pure parsing and encoding — no I/O. The three sub-modules cover the three
//! phases of an FBB forwarding session:
//!
//! 1. **SID exchange** — system identification and capability negotiation.
//! 2. **Proposal/disposition** — `FA`/`FB` proposal lines and `FS` responses.
//! 3. **Binary transfer** — framed message data with checksums.

pub mod b2;
pub mod compress;
pub mod lzhuf;
pub mod proposal;
pub mod sid;
pub mod transfer;

pub const HANGUP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Take the first non-empty line out of `buf`, CR, LF or CRLF ended
/// and trimmed, leaving what follows it: a CRLF's LF goes with its
/// line, so what follows a proposal batch is the binary frame that
/// was sent, not a stray LF the frame decoder refuses.
pub fn take_line(buf: &mut Vec<u8>) -> Option<String> {
    while let Some(pos) = buf.iter().position(|&b| b == b'\r' || b == b'\n') {
        let end = if buf[pos] == b'\r' && buf.get(pos + 1) == Some(&b'\n') { pos + 1 } else { pos };
        let line_bytes: Vec<u8> = buf.drain(..=end).collect();
        let line = String::from_utf8_lossy(&line_bytes).trim().to_owned();
        if !line.is_empty() {
            return Some(line);
        }
    }
    None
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
