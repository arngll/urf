// SPDX-License-Identifier: ISC

//! ABTP session mode.
//!
//! Design: [abtp-wiring](/docs/ubbnode/design/abtp-wiring.md)
//!
//! Handles inbound ABTP connections, which carry COBS-framed binary with
//! HMAC-SHA256 authenticated frames.  The sans-IO
//! [`Inbound`](urf_forward::abtp::Inbound) sequencer drives the protocol, and
//! this module connects it to the session's TTY and the forward task.

pub(crate) mod answering;

use super::{Bridge, Leave, MailHandles, Mode};
use crate::session::State;
use async_trait::async_trait;
use urf_term::Tty;

pub(super) struct AbtpMode {
    mail: MailHandles,
}

impl AbtpMode {
    pub(crate) fn new(mail: MailHandles) -> Self {
        Self { mail }
    }

    async fn run_inner(&self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        let answering = answering::Answering {
            forward: &self.mail.forward,
            auth: &self.mail.auth,
            remote: state.id,
        };
        answering::answer(&answering, &mut Bridge::new(tty, state)).await;
        None
    }
}

#[async_trait]
impl Mode for AbtpMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        tty.set_mode(urf_term::Mode::Raw);
        let result = self.run_inner(tty, state).await;
        tty.set_mode(urf_term::Mode::Cooked);
        result
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use messagesd_client::forward::abtp::framed;
    use tokio::time::Instant;
    use urf::circuit::IdleLimit;

    use super::*;
    use crate::session::mock_io::MockIo;
    use crate::test_util::{OnePacketEvery, spawn_station, test_state, within_an_hour};

    const HELLO_OF_ANOTHER: &[u8] = b"\x01G4KLX-7";
    const REFUSAL: &[u8] = b"\x05the hello names G4KLX-7, the caller is N7LEM";

    #[tokio::test(start_paused = true)]
    async fn a_partner_that_has_stopped_reading_is_given_up_on_at_the_idle_limit() {
        let (station, _cancel) = spawn_station();
        let mut io = MockIo::stopped_reading_after(&framed(HELLO_OF_ANOTHER)).await;
        let mut state = test_state();
        state.idle_limit = IdleLimit::After(Duration::from_secs(300));
        let began = Instant::now();
        let mut mode = AbtpMode::new(station.mail());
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
            partner.send(framed(HELLO_OF_ANOTHER)).await.unwrap();
        });
        let mut state = test_state().carried_by(Some(Arc::new(slow)));
        state.idle_limit = IdleLimit::After(Duration::from_secs(300));
        let mut mode = AbtpMode::new(station.mail());
        assert_eq!(within_an_hour(mode.run(io.tty(), &mut state)).await, None);
        assert_eq!(
            io.take_output().await,
            [String::from_utf8_lossy(&framed(REFUSAL)).into_owned()]
        );
    }
}
