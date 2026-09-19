// SPDX-License-Identifier: MIT

//! FBB relay session mode — mail offered to us over a session.
//!
//! Design: [forward-session](/docs/design/forward-session.md)
//!
//! A forwarding partner announces itself by sending a SID as the first
//! line it writes.  The BBS sees that and transitions here, so by the
//! time this mode runs the SIDs have been exchanged: ours went out with
//! the BBS welcome, followed by the prompt a LinBPQ caller waits for,
//! and theirs is the line that brought us here.  What remains is the
//! proposal and receive loop, which
//! [`fbb_receive`](crate::apps::fbb_receive) already speaks over its own
//! [`FbbIo`]; this module is the bridge from a session's [`Io`] to it.
//!
//! The same protocol over TCP is [`relay`](crate::apps::relay), which
//! authenticates a caller first.  A session already knows who called.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use crate::apps::fbb_receive::{self, FbbIo};
use crate::apps::session::{Error, State};
use crate::apps::tty::Tty;
use crate::mail::fbb::sid::SidFlags;

use super::{MailHandles, Mode, Next};

/// A session's [`Io`] seen as an [`FbbIo`].
///
/// Reads raw; the FBB loop frames lines itself.  A forwarding partner
/// is not a terminal: its bytes must not be echoed, and a 0x15 or 0x17
/// inside a binary block is data, not a line kill, so none of the
/// TTY's cooked discipline may touch them (usrv-uug).
/// `read_raw_bytes` puts the TTY in raw mode on its first call and
/// hands over whatever the line codec still held, and every line this
/// writes ends in an explicit CR.
///
/// A lost connection is the end of input to the FBB loop, where the
/// session reports it as an error, so a disconnect becomes EOF and
/// everything else stays an error.
struct Bridge<'a> {
    tty: &'a mut Tty,
    idle: Duration,
}

impl<'a> Bridge<'a> {
    fn new(tty: &'a mut Tty, idle: Duration) -> Self {
        Self { tty, idle }
    }
}

impl FbbIo for Bridge<'_> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
        match tokio::time::timeout(self.idle, self.tty.read_raw_bytes(buf)).await {
            Ok(Ok(n)) => Ok(n),
            Ok(Err(Error::Disconnected)) => Ok(0),
            Ok(Err(e)) => Err(io::Error::other(e.to_string())),
            Err(_elapsed) => Ok(0),
        }
    }

    async fn send_line(&mut self, line: &str) -> Result<(), io::Error> {
        let mut out = line.as_bytes().to_vec();
        out.push(b'\r');
        self.tty.send_raw(&out).await.map_err(|e| io::Error::other(e.to_string()))
    }
}

/// Inbound FBB relay mode.
///
/// Ephemeral — one per session, never cached.  A forwarding session is
/// over when the partner has nothing left to propose.
pub(super) struct FbbRelayMode {
    mail: MailHandles,
    ours: SidFlags,
    theirs: SidFlags,
}

impl FbbRelayMode {
    pub(super) fn new(mail: MailHandles, ours: SidFlags, theirs: SidFlags) -> Self {
        Self { mail, ours, theirs }
    }
}

impl Mode for FbbRelayMode {
    fn run<'a>(
        &'a mut self,
        tty: &'a mut Tty,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(async move {
            let remote = state.id.to_string();
            let label = format!("BBS {remote}");
            let mut bridge = Bridge::new(tty, state.idle_limit());
            let outcome = fbb_receive::run_fbb_receive(
                &mut bridge,
                &label,
                &remote,
                &self.ours,
                &self.theirs,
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

    fn suspend(&mut self, _tty: &mut Tty) {
        // Ephemeral mode — nothing to preserve.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::session::mock_io::MockIo;

    #[tokio::test]
    async fn a_kill_character_in_a_block_is_data() {
        let mut io = MockIo::new();
        io.push_bytes(b"FS Y\r\x01\x15\x17");
        let mut bridge = Bridge::new(io.tty(), Duration::from_secs(30));

        let mut buf = [0u8; 16];
        let n = bridge.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"FS Y\r\x01\x15\x17");
    }

    #[tokio::test]
    async fn a_line_written_ends_in_an_explicit_cr() {
        let mut io = MockIo::new();
        {
            let mut bridge = Bridge::new(io.tty(), Duration::from_secs(30));
            bridge.send_line("FS Y").await.unwrap();
        }
        assert_eq!(io.take_output().await, vec!["FS Y\r".to_owned()]);
    }
}
