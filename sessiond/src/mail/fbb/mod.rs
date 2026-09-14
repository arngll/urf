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
pub mod proposal;
pub mod sid;
pub mod transfer;

pub const HANGUP_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Take the first non-empty line out of `buf`, CR or LF ended and
/// trimmed, leaving what follows it.
pub fn take_line(buf: &mut Vec<u8>) -> Option<String> {
    while let Some(pos) = buf.iter().position(|&b| b == b'\r' || b == b'\n') {
        let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
        let line = String::from_utf8_lossy(&line_bytes).trim().to_owned();
        if !line.is_empty() {
            return Some(line);
        }
    }
    None
}
