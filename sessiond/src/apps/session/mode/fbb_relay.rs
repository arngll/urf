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
//! [`answer`](crate::apps::forward::session::answer) drives over a
//! [`Link`]; this module is the bridge from a session's [`Tty`] to it.
//!
//! The same protocol over TCP is [`relay`](crate::apps::relay), which
//! authenticates a caller first.  A session already knows who called.

use bytes::Bytes;

use crate::apps::forward::session::{self as forward, Link};
use crate::apps::session::State;
use crate::apps::tty::{self, Tty};
use crate::mail::fbb::sid::SidFlags;
use crate::protocol::transport::{self, Close, Received};

use super::{MailHandles, Mode, Next};
use async_trait::async_trait;

/// A session's [`Tty`] seen as a [`Link`].
///
/// Reads raw; the state machine frames lines itself.  A forwarding
/// partner is not a terminal: its bytes must not be echoed, and a
/// 0x15 or 0x17 inside a binary block is data, not a line kill, so
/// none of the TTY's cooked discipline may touch them (usrv-uug).
/// `read_raw_bytes` puts the TTY in raw mode on its first call and
/// hands over whatever the line codec still held.
struct Bridge<'a> {
    tty: &'a mut Tty,
}

impl<'a> Bridge<'a> {
    fn new(tty: &'a mut Tty) -> Self {
        Self { tty }
    }
}

impl Link for Bridge<'_> {
    async fn recv(&mut self) -> Result<Received, transport::Error> {
        let mut chunk = [0u8; 4096];
        match self.tty.read_raw_bytes(&mut chunk).await {
            Ok(0) | Err(tty::Error::Disconnected) => Ok(Received::Closed(Close::normal())),
            Ok(n) => Ok(Received::Data(Bytes::copy_from_slice(&chunk[..n]))),
            Err(e) => {
                log::warn!("FBB relay: reading the session: {e}");
                Err(transport::Error::Disconnected)
            }
        }
    }

    async fn send(&mut self, data: Bytes) -> Result<(), transport::Error> {
        self.tty.send_raw(&data).await.map_err(|_| transport::Error::Disconnected)
    }

    async fn close(&mut self) {}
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

#[async_trait]
impl Mode for FbbRelayMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        let label = format!("BBS {}", state.id);
        let idle = state.idle_limit();
        let mut bridge = Bridge::new(tty);
        let outcome = forward::answer(
            &self.mail.forward,
            &state.id,
            &mut bridge,
            &self.ours,
            &self.theirs,
            Some(idle),
        )
        .await;
        match outcome {
            Ok(end) => log::info!("{label}: forwarding session ended: {end:?}"),
            Err(e) => log::warn!("{label}: forwarding session failed: {e}"),
        }
        None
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
        let mut bridge = Bridge::new(io.tty());

        assert_eq!(
            bridge.recv().await,
            Ok(Received::Data(Bytes::from_static(b"FS Y\r\x01\x15\x17")))
        );
    }

    #[tokio::test]
    async fn what_is_written_reaches_the_caller_as_it_is() {
        let mut io = MockIo::new();
        {
            let mut bridge = Bridge::new(io.tty());
            bridge.send(Bytes::from_static(b"FS Y\r")).await.unwrap();
        }
        assert_eq!(io.take_output().await, vec!["FS Y\r".to_owned()]);
    }
}
