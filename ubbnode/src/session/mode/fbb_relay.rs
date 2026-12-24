// SPDX-License-Identifier: ISC

//! FBB relay session mode, which receives mail offered over a session.
//!
//! Design: [forward-session](/docs/ubbnode/design/forward-session.md)
//!
//! A forwarding partner announces itself by sending a SID as the first line
//! it writes.  The BBS recognizes the SID and switches to this mode, so the
//! SIDs have been exchanged by the time it runs: the BBS sent ours with its
//! welcome, followed by the prompt a LinBPQ caller waits for, and theirs is
//! the line that caused the switch.  The proposals and messages that follow
//! are handled by [`answer`](messagesd_client::forward::session::answer), which
//! runs over a [`Link`].  This module connects a session's [`Tty`] to it.
//!
//! stationd's `relay` serves the same protocol over TCP, and authenticates
//! the caller first.  Here the session has already identified the caller.

use crate::session::State;
use messagesd_client::forward::session as forward;
use urf_forward::fbb::sid::SidFlags;
use urf_term::Tty;

use super::{Bridge, Leave, MailHandles, Mode};
use async_trait::async_trait;

/// Inbound FBB relay mode.
///
/// A new one is made for each forwarding session, which is over when the
/// partner has nothing left to propose.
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
    use crate::session::mock_io::MockIo;
    use bytes::Bytes;
    use messagesd_client::forward::session::Link;
    use urf::types::circuit::Received;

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
