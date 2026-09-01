// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Node command session mode.
//!
//! Design: [session-modes](/docs/design/session-modes.md)
//!
//! [`NodeMode`] wraps a [`TextUi`](crate::apps::node::TextUi) and
//! implements [`Mode`] for interactive node command sessions — the
//! default mode entered on connection.  The mode's job is purely
//! the IO loop: read a line, call `process_line`, iterate the
//! response vector, send each to IO.  Identical pattern to
//! [`BbsMode`](super::bbs::BbsMode).

use std::future::Future;
use std::pin::Pin;

use crate::apps::node::{self, Response};
use crate::apps::session::{Error, Io, State};

use super::{Mode, Next};

// ── NodeMode ─────────────────────────────────────────────────────────

/// Node command session mode.
///
/// The default mode entered on connection.  Owns a [`TextUi`]
/// and dispatches lexed tokens through the text UI's sans-IO parser.
/// Cached by the session across mode transitions — re-entering Node
/// resumes with all state intact.
pub(super) struct NodeMode {
    /// The text UI wrapping the composable command stack.
    ui: node::TextUi,
}

impl NodeMode {
    /// Create a new node mode wrapping the given text UI.
    pub(super) fn new(ui: node::TextUi) -> Self {
        Self { ui }
    }

    /// Read a line with idle-timeout enforcement.
    async fn read_line<I: Io>(io: &mut I, state: &State) -> Result<String, Error> {
        let deadline = state.remaining_idle_time();
        match tokio::time::timeout(deadline, io.read_line()).await {
            Ok(result) => result,
            Err(_elapsed) => {
                let _ = io.send("Timeout\n").await;
                Err(Error::IdleTimeout)
            }
        }
    }

    /// The interactive node command loop.
    ///
    /// Reads lines, dispatches through the text UI, and sends
    /// responses to IO.  Returns `Some(Next)` for mode transitions
    /// or `None` to end the session.
    async fn command_loop<I: Io>(&mut self, io: &mut I, state: &mut State) -> Option<Next> {
        loop {
            let line = match Self::read_line(io, state).await {
                Ok(l) => l,
                Err(e) => {
                    log::debug!("node command_loop: read_line error: {e} → None");
                    return None;
                }
            };
            state.touch();

            let responses = self.ui.process_line(&line, state).await;
            for resp in responses {
                match resp {
                    Response::Output(text) => {
                        if io.send(&text).await.is_err() {
                            return None;
                        }
                    }
                    Response::Prompt => {
                        if io.send(&state.prompt()).await.is_err() {
                            return None;
                        }
                    }
                    Response::Disconnect => {
                        let _ = io.send("73 de ubpq\n").await;
                        return None;
                    }
                    Response::Transition(next) => return Some(next),
                }
            }
        }
    }
}

// ── Mode implementation ──────────────────────────────────────────────

impl<I: Io> Mode<I> for NodeMode {
    fn run<'a>(
        &'a mut self,
        io: &'a mut I,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(self.command_loop(io, state))
    }

    fn suspend(&mut self, _io: &mut I) {
        // Node mode is line-oriented — no unconsumed bytes to push back.
    }
}
