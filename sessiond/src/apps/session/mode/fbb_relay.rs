// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! FBB relay session mode — mail offered to us over a session.
//!
//! Design: [forward-session](/docs/design/forward-session.md)
//!
//! A forwarding partner announces itself by sending a SID as the first
//! line it writes.  The BBS sees that and transitions here, so by the
//! time this mode runs the SIDs have been exchanged: ours went out with
//! the BBS welcome and theirs is the line that brought us here.  What
//! remains is the proposal and receive loop, which
//! [`fbb_receive`](crate::apps::fbb_receive) already speaks over its own
//! [`FbbIo`]; this module is the bridge from a session's [`Io`] to it.
//!
//! The same protocol over TCP is [`relay`](crate::apps::relay), which
//! authenticates a caller first.  A session already knows who called.

use std::future::Future;
use std::io;
use std::pin::Pin;

use crate::apps::fbb_receive::{self, FbbIo};
use crate::apps::session::{Error, Io, State};

use super::{MailHandles, Mode, Next};

/// A session's [`Io`] seen as an [`FbbIo`].
///
/// Reads raw and frames lines itself.  A forwarding partner is not a
/// terminal: its bytes must not be echoed, and a 0x15 or 0x17 inside a
/// binary block is data, not a line kill, so none of the TTY's cooked
/// discipline may touch them (usrv-uug).  `read_raw_bytes` puts the TTY
/// in raw mode on its first call and hands over whatever the line codec
/// still held, and every line this writes ends in an explicit CR.
///
/// A lost connection is the end of input to the FBB loop, where the
/// session reports it as an error, so a disconnect becomes `None` and
/// everything else stays an error.
struct Bridge<'a, I: Io> {
    io: &'a mut I,
    /// Bytes read past the line being returned.
    buf: Vec<u8>,
}

impl<'a, I: Io> Bridge<'a, I> {
    fn new(io: &'a mut I) -> Self {
        Self { io, buf: Vec::new() }
    }

    /// Take the first complete line out of `buf`, CR or LF ended.
    fn take_line(&mut self) -> Option<String> {
        let end = self.buf.iter().position(|&b| b == b'\r' || b == b'\n')?;
        let line = String::from_utf8_lossy(&self.buf[..end]).into_owned();
        let pair = matches!(
            (self.buf.get(end), self.buf.get(end + 1)),
            (Some(b'\r'), Some(b'\n')) | (Some(b'\n'), Some(b'\r'))
        );
        self.buf.drain(..=end + usize::from(pair));
        Some(line)
    }
}

impl<I: Io> FbbIo for Bridge<'_, I> {
    async fn read_line(&mut self) -> Result<Option<String>, io::Error> {
        loop {
            if let Some(line) = self.take_line() {
                return Ok(Some(line));
            }
            let mut chunk = [0u8; 512];
            match self.io.read_raw_bytes(&mut chunk).await {
                Ok(0) => return Ok(None),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(Error::Disconnected) => return Ok(None),
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
        }
    }

    async fn send_line(&mut self, line: &str) -> Result<(), io::Error> {
        let mut out = line.as_bytes().to_vec();
        out.push(b'\r');
        self.io.send_raw(&out).await.map_err(|e| io::Error::other(e.to_string()))
    }

    async fn read_raw(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
        if !self.buf.is_empty() {
            let n = self.buf.len().min(buf.len());
            buf[..n].copy_from_slice(&self.buf[..n]);
            self.buf.drain(..n);
            return Ok(n);
        }
        self.io.read_raw_bytes(buf).await.map_err(|e| io::Error::other(e.to_string()))
    }

    fn drain_read_buffer(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.buf)
    }
}

/// Inbound FBB relay mode.
///
/// Ephemeral — one per session, never cached.  A forwarding session is
/// over when the partner has nothing left to propose.
pub(super) struct FbbRelayMode {
    mail: MailHandles,
}

impl FbbRelayMode {
    pub(super) fn new(mail: MailHandles) -> Self {
        Self { mail }
    }
}

impl<I: Io> Mode<I> for FbbRelayMode {
    fn run<'a>(
        &'a mut self,
        io: &'a mut I,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(async move {
            let remote = state.id.to_string();
            let label = format!("BBS {remote}");
            let mut bridge = Bridge::new(io);
            let outcome = fbb_receive::run_fbb_receive(
                &mut bridge,
                &label,
                &remote,
                &self.mail.messages,
                Some(&self.mail.forward),
            )
            .await;
            match outcome {
                Ok(outcome) => {
                    log::info!("{label}: forwarding session ended: {outcome:?}");
                }
                Err(e) => {
                    log::warn!("{label}: forwarding session failed: {e}");
                }
            }
            None
        })
    }

    fn suspend(&mut self, _io: &mut I) {
        // Ephemeral mode — nothing to preserve.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::session::mock_io::MockIo;

    #[tokio::test]
    async fn a_chunk_of_cr_ended_lines_reads_back_one_line_at_a_time() {
        let mut io = MockIo::new();
        io.push_input("FA P N7LEM VK2DOT\rFS Y\r");
        let mut bridge = Bridge::new(&mut io);

        assert_eq!(bridge.read_line().await.unwrap(), Some("FA P N7LEM VK2DOT".to_owned()));
        assert_eq!(bridge.read_line().await.unwrap(), Some("FS Y".to_owned()));
        assert_eq!(bridge.read_line().await.unwrap(), None, "input is spent");
    }

    #[tokio::test]
    async fn a_crlf_pair_ends_one_line() {
        let mut io = MockIo::new();
        io.push_input("FF\r\nFQ\r");
        let mut bridge = Bridge::new(&mut io);

        assert_eq!(bridge.read_line().await.unwrap(), Some("FF".to_owned()));
        assert_eq!(bridge.read_line().await.unwrap(), Some("FQ".to_owned()));
    }

    #[tokio::test]
    async fn what_follows_a_line_is_handed_to_the_binary_phase() {
        let mut io = MockIo::new();
        io.push_input("FS Y\r\u{1}\u{15}\u{17}");
        let mut bridge = Bridge::new(&mut io);

        assert_eq!(bridge.read_line().await.unwrap(), Some("FS Y".to_owned()));
        let mut buf = [0u8; 8];
        let n = bridge.read_raw(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"\x01\x15\x17", "a kill character in a block is data");
    }

    #[tokio::test]
    async fn a_line_written_ends_in_an_explicit_cr() {
        let mut io = MockIo::new();
        {
            let mut bridge = Bridge::new(&mut io);
            bridge.send_line("FS Y").await.unwrap();
        }
        assert_eq!(io.take_output(), vec!["FS Y\r".to_owned()]);
    }
}
