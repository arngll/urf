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
/// Two differences to reconcile.  A session's `read_line` reports a lost
/// connection as an error where the FBB loop wants the end of input, so
/// a disconnect becomes `None` and everything else stays an error.  And
/// the session's `read_raw_bytes` drains whatever the line codec still
/// held on its first call, so there is nothing for `drain_read_buffer`
/// to hand over.
struct Bridge<'a, I: Io> {
    io: &'a mut I,
}

impl<I: Io> FbbIo for Bridge<'_, I> {
    async fn read_line(&mut self) -> Result<Option<String>, io::Error> {
        match self.io.read_line().await {
            Ok(line) => Ok(Some(line)),
            Err(Error::Disconnected) => Ok(None),
            Err(e) => Err(io::Error::other(e.to_string())),
        }
    }

    async fn send_line(&mut self, line: &str) -> Result<(), io::Error> {
        self.io.send(&format!("{line}\r")).await.map_err(|e| io::Error::other(e.to_string()))
    }

    async fn read_raw(&mut self, buf: &mut [u8]) -> Result<usize, io::Error> {
        self.io.read_raw_bytes(buf).await.map_err(|e| io::Error::other(e.to_string()))
    }

    fn drain_read_buffer(&mut self) -> Vec<u8> {
        Vec::new()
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
            let mut bridge = Bridge { io };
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
