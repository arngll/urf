// SPDX-License-Identifier: ISC

//! ABTP session mode.
//!
//! Design: [abtp-wiring](/docs/ubbnode/design/abtp-wiring.md)
//!
//! Handles inbound ABTP connections.  An ABTP session uses raw binary
//! transport with COBS framing and HMAC-SHA256 authenticated frames.
//! The sans-IO [`Inbound`](urf::mail::abtp::Inbound) sequencer drives the protocol;
//! this module wires it to session IO and the message store.

use urf::mail::forward::abtp;

use super::{Bridge, Leave, MailHandles, Mode};
use crate::session::State;
use async_trait::async_trait;
use urf::tty::Tty;

pub(super) struct AbtpMode {
    mail: MailHandles,
}

impl AbtpMode {
    pub(crate) fn new(mail: MailHandles) -> Self {
        Self { mail }
    }

    async fn run_inner(&self, tty: &mut Tty, state: &State) -> Option<Leave> {
        let answering = abtp::Answering {
            forward: &self.mail.forward,
            identity: &self.mail.identity,
            remote: state.id,
            idle: state.idle_timeout,
        };
        abtp::answer(&answering, &mut Bridge::new(tty)).await;
        None
    }
}

#[async_trait]
impl Mode for AbtpMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        tty.set_mode(urf::tty::Mode::Raw);
        let result = self.run_inner(tty, state).await;
        tty.set_mode(urf::tty::Mode::Cooked);
        result
    }

    fn suspend(&mut self, _tty: &mut Tty) {
        // Ephemeral mode — nothing to preserve.
    }
}
