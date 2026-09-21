// SPDX-License-Identifier: MIT

//! Gateway session mode.
//!
//! Design: [session-modes](/docs/design/session-modes.md)
//!
//! [`GatewayMode`] implements [`Mode`] for outbound L4 connects.
//! The mode handles exit commands (`/B`, `/BYE`) locally; all other
//! input is forwarded as data with a trailing CR.

use std::sync::Arc;

use bytes::Bytes;

use crate::core::sessions::Sessions;
use crate::core::transport::CircuitId;
use crate::protocol::transport::{self, Adapter, Close, Reason, Received, Reset};
use crate::types::keys::SessionKey;

use crate::apps::session::State;
use crate::apps::tty::Tty;

use super::{Mode, Next};
use async_trait::async_trait;

pub struct PlacedCall {
    sessions: Sessions,
    caller: SessionKey,
    circuit: CircuitId,
}

impl PlacedCall {
    pub fn new(sessions: Sessions, caller: SessionKey, circuit: CircuitId) -> Self {
        Self { sessions, caller, circuit }
    }
}

impl Drop for PlacedCall {
    fn drop(&mut self) {
        let mut table = self.sessions.inner().write().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = table.get_mut(self.caller)
            && record.placed.as_ref().is_some_and(|placed| placed.circuit == self.circuit)
        {
            record.placed = None;
        }
    }
}

/// Gateway session mode — bidirectional relay to a remote station.
///
/// Ephemeral (not cached) — each outbound connect creates a fresh
/// instance over the circuit the call placed.
///
/// The mode is line-oriented (cooked): user input is read via
/// `read_line`, and `/B` exits cleanly.  Data sent to the remote
/// has a trailing CR appended (matching AX.25/NET/ROM convention).
pub struct GatewayMode {
    adapter: Arc<dyn Adapter>,
    placed: Option<PlacedCall>,
}

impl GatewayMode {
    pub fn new(adapter: Arc<dyn Adapter>, placed: Option<PlacedCall>) -> Self {
        Self { adapter, placed }
    }

    /// Relay phase: bidirectional data relay.
    ///
    /// Multiplexes between user input, incoming data, and idle
    /// timeout.  Returns the mode transition when the relay ends.
    async fn relay(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        loop {
            let idle_deadline = tokio::time::Instant::now() + state.remaining_idle_time();
            tokio::select! {
                line = tty.read_line() => {
                    match line {
                        Ok(line) => {
                            state.touch();
                            let text = String::from_utf8_lossy(&line);
                            let trimmed = text.trim();
                            if trimmed.eq_ignore_ascii_case("/B")
                                || trimmed.eq_ignore_ascii_case("/BYE")
                            {
                                self.adapter.disconnect();
                                log::debug!("gateway relay: user /B → Node");
                                return Some(Next::Node);
                            }
                            let mut data = line.to_vec();
                            data.push(b'\r');
                            if self.adapter.send(Bytes::from(data)).await.is_err() {
                                let _ = tty.send("Station gone\n").await;
                                log::debug!("gateway relay: the circuit is gone → Node");
                                return Some(Next::Node);
                            }
                        }
                        Err(e) => {
                            self.adapter.disconnect();
                            log::debug!("gateway relay: tty.read_line error: {e} → None");
                            return None;
                        }
                    }
                }

                received = self.adapter.recv() => {
                    match received {
                        Ok(Received::Data(data)) => {
                            if tty.send_bytes(&data).await.is_err() {
                                log::debug!("gateway relay: tty.send error → None");
                                return None;
                            }
                        }
                        Ok(Received::Reset(reset)) => {
                            if tty.send(&was_reset(&reset)).await.is_err() {
                                log::debug!("gateway relay: tty.send error → None");
                                return None;
                            }
                        }
                        Ok(Received::Closed(close)) => {
                            let _ = tty.send(&disconnected(&close)).await;
                            log::debug!("gateway relay: Disconnected → Node");
                            return Some(Next::Node);
                        }
                        Err(transport::Error::Disconnected) => {
                            let _ = tty.send("Station gone\n").await;
                            log::debug!("gateway relay: the circuit is gone → Node");
                            return Some(Next::Node);
                        }
                    }
                }

                () = tokio::time::sleep_until(idle_deadline) => {
                    self.adapter.disconnect();
                    let _ = tty.send("Timeout\n").await;
                    log::debug!("gateway relay: idle timeout → Node");
                    return Some(Next::Node);
                }
            }
        }
    }
}

fn disconnected(close: &Close) -> String {
    match close.reason {
        Reason::Normal if close.detail.is_empty() => "Disconnected by remote\n".to_owned(),
        _ => format!("Disconnected: {close}\n"),
    }
}

fn was_reset(reset: &Reset) -> String {
    format!("Reset {reset}\n")
}

#[async_trait]
impl Mode for GatewayMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        if tty.send("Connected\n").await.is_err() {
            self.adapter.disconnect();
            self.placed = None;
            return None;
        }
        let left = self.relay(tty, state).await;
        self.placed = None;
        log::debug!("gateway run: relay returned {left:?}");
        left
    }

    fn suspend(&mut self, _tty: &mut Tty) {
        // Gateway is ephemeral — no state to preserve.
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use bytes::Bytes;
    use tokio::sync::mpsc;

    use super::*;

    use crate::apps::session::Proven;
    use crate::apps::session::mock_io::MockIo;
    use crate::protocol::transport::{ResetReason, pair};
    use crate::types::station;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"))
    }

    struct Scripted {
        received: tokio::sync::Mutex<mpsc::Receiver<Result<Received, transport::Error>>>,
        sent: mpsc::Sender<Bytes>,
        hung_up: AtomicBool,
    }

    #[async_trait]
    impl Adapter for Scripted {
        async fn send(&self, data: Bytes) -> Result<(), transport::Error> {
            self.sent.send(data).await.map_err(|_| transport::Error::Disconnected)
        }

        async fn recv(&self) -> Result<Received, transport::Error> {
            let next = self.received.lock().await.recv().await;
            next.unwrap_or(Err(transport::Error::Disconnected))
        }

        fn disconnect(&self) {
            self.hung_up.store(true, Ordering::SeqCst);
        }
    }

    type Script = mpsc::Sender<Result<Received, transport::Error>>;

    fn scripted() -> (GatewayMode, Arc<Scripted>, Script, mpsc::Receiver<Bytes>) {
        let (script, received) = mpsc::channel(16);
        let (sent, collected) = mpsc::channel(16);
        let far = Arc::new(Scripted {
            received: tokio::sync::Mutex::new(received),
            sent,
            hung_up: AtomicBool::new(false),
        });
        (GatewayMode::new(far.clone(), None), far, script, collected)
    }

    async fn after(millis: u64) {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }

    #[tokio::test]
    async fn slash_b_hangs_up_the_call_and_returns_to_the_node() {
        for bye in ["/B\r", "/bye\r"] {
            let (mut mode, far, _script, _collected) = scripted();
            let mut io = MockIo::new();
            let user = io.feed();
            tokio::spawn(async move {
                after(10).await;
                user.send(Bytes::from(bye)).await.unwrap();
            });
            let mut state = test_state();

            assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
            assert_eq!(io.take_output().await, ["Connected\n"]);
            assert!(far.hung_up.load(Ordering::SeqCst));
        }
    }

    #[tokio::test]
    async fn data_goes_both_ways_and_a_line_goes_out_with_a_cr() {
        let (mut mode, _far, script, mut collected) = scripted();
        let mut io = MockIo::new();
        let user = io.feed();
        tokio::spawn(async move {
            after(10).await;
            script.send(Ok(Received::Data(Bytes::from("Hello from remote\n")))).await.unwrap();
            after(10).await;
            user.send(Bytes::from("Hello from user\r")).await.unwrap();
            after(10).await;
            user.send(Bytes::from("/B\r")).await.unwrap();
        });
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(io.take_output().await, ["Connected\n", "Hello from remote\n"]);
        assert_eq!(collected.recv().await.as_deref(), Some(&b"Hello from user\r"[..]));
    }

    #[tokio::test]
    async fn a_pair_of_adapters_carries_the_relay_end_to_end() {
        let (near, far) = pair(16);
        let mut mode = GatewayMode::new(Arc::new(near), None);
        let mut io = MockIo::new();
        let user = io.feed();
        tokio::spawn(async move {
            after(10).await;
            user.send(Bytes::from("hello\r")).await.unwrap();
            let heard = far.recv().await;
            assert_eq!(heard, Ok(Received::Data(Bytes::from("hello\r"))));
            far.send(Bytes::from("hi back\n")).await.unwrap();
            after(10).await;
            far.disconnect();
            after(500).await;
            drop(user);
        });
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(
            io.take_output().await,
            ["Connected\n", "hi back\n", "Disconnected by remote\n"]
        );
    }

    #[tokio::test]
    async fn a_circuit_the_engine_closed_tells_the_operator_why() {
        let (mut mode, _far, script, _collected) = scripted();
        let mut io = MockIo::new();
        let _user = io.feed();
        let close =
            Close { reason: Reason::LinkFailure, detail: "T1 retries exhausted".to_owned() };
        script.send(Ok(Received::Closed(close))).await.unwrap();
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(
            io.take_output().await,
            ["Connected\n", "Disconnected: link failure: T1 retries exhausted\n"]
        );
    }

    #[tokio::test]
    async fn a_reset_tells_the_operator_and_the_relay_goes_on() {
        let (mut mode, _far, script, _collected) = scripted();
        let mut io = MockIo::new();
        let _user = io.feed();
        tokio::spawn(async move {
            after(10).await;
            let reset = Reset { reason: ResetReason::Remote, detail: String::new() };
            script.send(Ok(Received::Reset(reset))).await.unwrap();
            script.send(Ok(Received::Data(Bytes::from("still here\n")))).await.unwrap();
            script.send(Ok(Received::Closed(Close::normal()))).await.unwrap();
        });
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(
            io.take_output().await,
            ["Connected\n", "Reset by remote\n", "still here\n", "Disconnected by remote\n"]
        );
    }

    #[tokio::test]
    async fn a_circuit_that_is_gone_says_so_and_returns_to_the_node() {
        let (mut mode, _far, script, _collected) = scripted();
        let mut io = MockIo::new();
        let _user = io.feed();
        drop(script);
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(io.take_output().await, ["Connected\n", "Station gone\n"]);
    }

    #[tokio::test]
    async fn the_caller_hanging_up_ends_the_call_and_the_session() {
        let (mut mode, far, _script, _collected) = scripted();
        let mut io = MockIo::with_input(vec![]);
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
        assert!(far.hung_up.load(Ordering::SeqCst));
    }

    /// A State whose idle timeout has already expired: a 1-second
    /// timeout with `last_activity` backdated 2 seconds.
    fn expired_state() -> State {
        let mut state = test_state();
        state.idle_timeout = Some(Duration::from_secs(1));
        state.last_activity = std::time::Instant::now() - Duration::from_secs(2);
        state
    }

    /// The user's telnet session should survive a gateway timeout —
    /// they should see "Timeout" and get their node prompt back, not
    /// have their TCP connection closed.
    #[tokio::test]
    async fn an_idle_timeout_hangs_up_the_call_and_returns_to_the_node() {
        let (mut mode, far, _script, _collected) = scripted();
        let mut io = MockIo::new();
        let _user = io.feed();
        let mut state = expired_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        assert_eq!(io.take_output().await, ["Connected\n", "Timeout\n"]);
        assert!(far.hung_up.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn suspend_is_no_op() {
        let (mut mode, _far, _script, _collected) = scripted();
        let mut io = MockIo::new();
        mode.suspend(io.tty());
    }
}
