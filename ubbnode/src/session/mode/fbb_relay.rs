// SPDX-License-Identifier: ISC

//! FBB relay session mode, which receives mail offered over a session.
//!
//! Design: [forward-session](/docs/messagesd/design/forward-session.md)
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

use super::{Bridge, Leave, MailHandles, Mode, NO_LIMIT};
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
        let remote = state.id;
        let outcome = forward::answer(
            &self.mail.forward,
            &remote,
            &mut Bridge::new(tty, state),
            &self.ours,
            &self.theirs,
            NO_LIMIT,
        )
        .await;
        match outcome {
            Ok(end) => log::info!("{label}: forwarding session ended: {end:?}"),
            Err(e) => log::warn!("{label}: forwarding session failed: {e}"),
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    use crate::session::mock_io::MockIo;
    use crate::test_util::{
        OnePacketEvery, TestStation, spawn_station, test_state, within_an_hour,
    };
    use bytes::Bytes;
    use messagesd_client::forward::session::Link;
    use tokio::time::Instant;
    use urf::circuit::Received;
    use urf_forward::fbb::sid;

    #[tokio::test]
    async fn a_kill_character_in_a_block_is_data() {
        let mut io = MockIo::new();
        io.push_bytes(b"FS Y\r\x01\x15\x17");
        let mut state = test_state();
        let mut bridge = Bridge::new(io.tty(), &mut state);

        let block = Bytes::from_static(b"FS Y\r\x01\x15\x17");
        assert_eq!(bridge.recv().await, Ok(Received::Data(block)));
    }

    #[tokio::test]
    async fn what_is_written_reaches_the_caller_as_it_is() {
        let mut io = MockIo::new();
        {
            let mut state = test_state();
            let mut bridge = Bridge::new(io.tty(), &mut state);
            bridge.send(Bytes::from_static(b"FS Y\r")).await.unwrap();
        }
        assert_eq!(io.take_output().await, vec!["FS Y\r".to_owned()]);
    }

    fn answering(station: &TestStation) -> FbbRelayMode {
        let theirs = sid::parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        FbbRelayMode::new(station.mail(), SidFlags::offered_to(None), theirs)
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_has_stopped_reading_is_given_up_on_at_the_idle_limit() {
        let (station, _cancel) = spawn_station();
        let mut io = MockIo::stopped_reading_after(b"FF\r").await;
        let mut state = test_state();
        state.idle_timeout = Duration::from_secs(300);
        let began = Instant::now();
        let mut mode = answering(&station);
        assert_eq!(within_an_hour(mode.run(io.tty(), &mut state)).await, None);
        assert_eq!(began.elapsed().as_secs(), 300);
    }

    #[tokio::test(start_paused = true)]
    async fn a_partner_is_waited_for_while_our_output_is_still_going_out_to_it() {
        let (station, _cancel) = spawn_station();
        let slow = OnePacketEvery {
            interval: Duration::from_secs(60),
            packets: 10,
            began: Instant::now(),
        };
        let mut io = MockIo::new();
        let partner = io.feed();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(800)).await;
            partner.send(Bytes::from_static(b"FF\r")).await.unwrap();
        });
        let mut state = test_state().carried_by(Some(Arc::new(slow)));
        state.idle_timeout = Duration::from_secs(300);
        let mut mode = answering(&station);
        assert_eq!(within_an_hour(mode.run(io.tty(), &mut state)).await, None);
        assert_eq!(io.take_output().await, ["FQ\r"]);
    }
}
