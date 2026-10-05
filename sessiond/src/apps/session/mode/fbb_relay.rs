// SPDX-License-Identifier: ISC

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

use crate::apps::forward::session::{self as forward};
use crate::apps::session::State;
use crate::apps::tty::Tty;
use crate::mail::fbb::sid::SidFlags;

use super::{Bridge, Leave, MailHandles, Mode};
use async_trait::async_trait;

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
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        let label = format!("BBS {}", state.id);
        let idle = state.idle_timeout;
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
    use crate::apps::forward::session::Link;
    use crate::apps::session::mock_io::MockIo;
    use crate::protocol::transport::Received;
    use bytes::Bytes;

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
