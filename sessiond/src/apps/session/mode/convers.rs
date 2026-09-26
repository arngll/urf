// SPDX-License-Identifier: MIT

//! The CONVERS conference as a session mode.
//!
//! Design: [convers](/docs/design/convers.md),
//! [session-modes](/docs/design/session-modes.md)
//!
//! [`ConversMode`] is the relay between the session's TTY and the
//! conference task: lines the operator types go to the conference,
//! and what it wants said comes back.  Every command belongs to the
//! conference, `/bye` included — the conference closes a caller by
//! dropping them, which the mode sees as its channel closing.

use bytes::Bytes;
use tokio::sync::mpsc;

use crate::apps::session::State;
use crate::apps::tty::Tty;

use super::{Mode, Next};
use async_trait::async_trait;

/// The conference, as one circuit sees it.
///
/// Bytes, not text, both ways: a circuit carrying another conference
/// host sends lines marked with `0xFF 0x80`, which is no UTF-8, and
/// the conference is the one that tells a host from a person.
pub(crate) struct ConversMode {
    /// What the conference wants this circuit told.
    said_rx: mpsc::Receiver<Bytes>,
    /// Lines off this circuit, for the conference.
    typed_tx: mpsc::Sender<Vec<u8>>,
    host: bool,
}

impl ConversMode {
    /// Relay between a circuit and the conference.
    pub(crate) fn new(said_rx: mpsc::Receiver<Bytes>, typed_tx: mpsc::Sender<Vec<u8>>) -> Self {
        Self { said_rx, typed_tx, host: false }
    }

    async fn relay(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        loop {
            let idle_deadline = state.idle_deadline();
            tokio::select! {
                line = tty.read_line() => {
                    let Ok(line) = line else { return None };
                    self.host |= crate::convers::protocol::marked(&line);
                    state.touch();
                    if self.typed_tx.send(line.to_vec()).await.is_err() {
                        return Some(Next::Node);
                    }
                }

                said = self.said_rx.recv() => {
                    match said {
                        Some(line) => {
                            if tty.send_raw(&line).await.is_err() {
                                return None;
                            }
                        }
                        // The conference let this caller go.
                        None => return (!self.host).then_some(Next::Node),
                    }
                }

                () = tokio::time::sleep_until(idle_deadline), if !self.host => {
                    tty.timed_out().await;
                    state.touch();
                    return Some(Next::Node);
                }
            }
        }
    }
}

#[async_trait]
impl Mode for ConversMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        self.relay(tty, state).await
    }

    fn suspend(&mut self, _tty: &mut Tty) {
        // The caller stays in the conference while they are elsewhere;
        // what is said to them waits in said_rx until they return.
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    use crate::apps::session::Proven;
    use crate::apps::session::mock_io::MockIo;
    use crate::types::station;
    use std::time::Duration;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), Proven::Nothing, id)
    }

    /// A mode with both ends of its channels in hand.
    fn relay() -> (ConversMode, mpsc::Sender<Bytes>, mpsc::Receiver<Vec<u8>>) {
        let (said_tx, said_rx) = mpsc::channel(16);
        let (typed_tx, typed_rx) = mpsc::channel(16);
        (ConversMode::new(said_rx, typed_tx), said_tx, typed_rx)
    }
    #[tokio::test]
    async fn an_idle_conference_returns_to_the_node_with_a_fresh_idle_time() {
        let (mut mode, _said_tx, _typed_rx) = relay();
        let mut io = MockIo::new();
        let _user = io.feed();
        let mut state = test_state();
        state.idle_timeout = std::time::Duration::from_secs(1);
        state.last_activity = tokio::time::Instant::now() - std::time::Duration::from_secs(2);

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(io.take_output().await, ["Timeout\n"]);
        assert!(state.idle_deadline() > tokio::time::Instant::now());
    }

    #[tokio::test]
    async fn every_line_reaches_the_conference_whole() {
        let (mut mode, _said_tx, mut typed_rx) = relay();
        let mut io = MockIo::with_input(vec!["/name N7LEM", "hello everyone"]);
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, None, "the caller hung up");
        drop(mode);

        assert_eq!(typed_rx.recv().await, Some(b"/name N7LEM".to_vec()));
        assert_eq!(typed_rx.recv().await, Some(b"hello everyone".to_vec()));
        assert_eq!(typed_rx.recv().await, None, "and nothing else was said");
    }

    #[tokio::test]
    async fn what_the_conference_says_reaches_the_caller() {
        let (mut mode, said_tx, _typed_rx) = relay();
        let mut io = MockIo::new();
        let mut state = test_state();

        said_tx.send(Bytes::from_static(b"<VK2DOT> hello\r\n")).await.unwrap();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            drop(said_tx);
        });

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(io.take_output().await, vec!["<VK2DOT> hello\r\n"]);
    }

    #[tokio::test]
    async fn the_conference_letting_a_caller_go_returns_them_to_the_node() {
        let (mut mode, said_tx, _typed_rx) = relay();
        let mut io = MockIo::new();
        let mut state = test_state();

        drop(said_tx);

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
    }

    #[tokio::test]
    async fn a_host_circuit_the_conference_lets_go_is_hung_up() {
        let (mut mode, said_tx, _typed_rx) = relay();
        let mut io = MockIo::new();
        let mut state = test_state();
        io.push_bytes(b"/\xff\x80HOST vk2dot 1.0\r");
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            drop(said_tx);
        });

        assert_eq!(mode.run(io.tty(), &mut state).await, None, "not left at the node prompt");
    }

    #[tokio::test(start_paused = true)]
    async fn a_circuit_that_spoke_as_a_host_is_never_timed_out() {
        let (mut mode, _said_tx, mut typed_rx) = relay();
        let mut io = MockIo::new();
        let mut state = test_state();
        io.push_bytes(b"/\xff\x80HOST vk2dot 1.0\r");

        let run = tokio::time::timeout(Duration::from_secs(3600), mode.run(io.tty(), &mut state));
        assert!(run.await.is_err(), "an hour idle, and the link still stands");
        assert_eq!(typed_rx.recv().await, Some(b"/\xff\x80HOST vk2dot 1.0".to_vec()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_idle_past_the_timeout_returns_to_the_node() {
        let (mut mode, _said_tx, _typed_rx) = relay();
        let mut io = MockIo::new();
        let mut state = test_state();
        io.push_input("hello");

        let run = tokio::time::timeout(Duration::from_secs(3600), mode.run(io.tty(), &mut state));
        assert_eq!(run.await, Ok(Some(Next::Node)));
    }

    #[tokio::test]
    async fn a_caller_who_hangs_up_is_gone() {
        let (mut mode, _said_tx, _typed_rx) = relay();
        let mut io = MockIo::with_input(vec![]);
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
    }
}
