// SPDX-License-Identifier: ISC

//! Gateway session mode.
//!
//! Design: [session-modes](/docs/sessiond/design/session-modes.md)
//!
//! [`GatewayMode`] implements [`Mode`] for outbound L4 connects.
//! The mode handles exit commands (`/B`, `/BYE`) locally; all other
//! input is forwarded as data with a trailing CR.

use urf::circuit;
use urf::circuit::Circuit;
use urf::circuit::Close;
use urf::circuit::Loss;
use urf::circuit::Reason;
use urf::circuit::Received;
use urf::circuit::Reset;
use urf::sessions::Sessions;
use urf::transport::CircuitId;
use urf::types::keys::SessionKey;

use crate::session::State;
use urf::tty::Tty;

use super::{Leave, Mode};
use async_trait::async_trait;

pub(crate) struct PlacedCall {
    sessions: Sessions,
    caller: SessionKey,
    circuit: CircuitId,
}

impl PlacedCall {
    pub(crate) fn new(sessions: Sessions, caller: SessionKey, circuit: CircuitId) -> Self {
        Self { sessions, caller, circuit }
    }
}

impl Drop for PlacedCall {
    fn drop(&mut self) {
        self.sessions.call_ended(self.caller, self.circuit);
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
pub(crate) struct GatewayMode {
    circuit: Circuit,
    placed: Option<PlacedCall>,
}

impl GatewayMode {
    pub(crate) fn new(circuit: Circuit, placed: Option<PlacedCall>) -> Self {
        Self { circuit, placed }
    }

    /// Relay phase: bidirectional data relay.
    ///
    /// Multiplexes between user input, incoming data, and idle
    /// timeout.  Returns the mode transition when the relay ends.
    async fn relay(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        loop {
            let idle_deadline = state.idle_deadline();
            tokio::select! {
                line = tty.read_line() => {
                    match line {
                        Ok(line) => {
                            state.touch();
                            let text = String::from_utf8_lossy(&line);
                            let trimmed = text.trim();
                            if super::is_bye(trimmed) {
                                self.circuit.disconnect();
                                log::debug!("gateway relay: user /B → back");
                                return Some(Leave::Back);
                            }
                            let mut data = line.to_vec();
                            data.push(b'\r');
                            let mut gone = false;
                            for piece in state.paclen.pieces(&data) {
                                if self.circuit.send(piece).await.is_err() {
                                    gone = true;
                                    break;
                                }
                            }
                            if gone {
                                let _ = tty.send("Station gone\n").await;
                                log::debug!("gateway relay: the circuit is gone → back");
                                return Some(Leave::Back);
                            }
                        }
                        Err(e) => {
                            self.circuit.disconnect();
                            log::debug!("gateway relay: tty.read_line error: {e} → None");
                            return None;
                        }
                    }
                }

                received = self.circuit.recv() => {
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
                        Ok(Received::Lost(loss)) => {
                            if tty.send(&was_lost(&loss)).await.is_err() {
                                log::debug!("gateway relay: tty.send error → None");
                                return None;
                            }
                        }
                        Ok(Received::Terminal(_)) => {}
                        Ok(Received::Closed(close)) => {
                            let _ = tty.send(&disconnected(&close)).await;
                            log::debug!("gateway relay: Disconnected → back");
                            return Some(Leave::Back);
                        }
                        Err(circuit::Error::Disconnected) => {
                            let _ = tty.send("Station gone\n").await;
                            log::debug!("gateway relay: the circuit is gone → back");
                            return Some(Leave::Back);
                        }
                    }
                }

                () = tokio::time::sleep_until(idle_deadline) => {
                    self.circuit.disconnect();
                    tty.timed_out().await;
                    state.touch();
                    log::debug!("gateway relay: idle timeout → back");
                    return Some(Leave::Back);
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

fn was_lost(loss: &Loss) -> String {
    format!("Data lost: {loss}\n")
}

#[async_trait]
impl Mode for GatewayMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        if tty.send("Connected\n").await.is_err() {
            self.circuit.disconnect();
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
    use std::time::Duration;

    use bytes::Bytes;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use super::*;

    use crate::session::Proven;
    use crate::session::mock_io::MockIo;
    use urf::circuit::LossReason;
    use urf::circuit::ResetReason;
    use urf::circuit::Sender;
    use urf::circuit::pair;
    use urf::test_util::Script;
    use urf::test_util::Scripted;
    use urf::types::station;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"))
    }

    fn scripted() -> (GatewayMode, CancellationToken, Script, mpsc::Receiver<Bytes>) {
        let (script, received) = mpsc::channel(16);
        let (sent, put) = mpsc::channel(16);
        let (data, collected) = mpsc::channel(16);
        tokio::spawn(collect_data(put, data));
        let hung_up = CancellationToken::new();
        let far = Circuit::new(Sender::new(sent, hung_up.clone()), Box::new(Scripted(received)));
        (GatewayMode::new(far, None), hung_up, script, collected)
    }

    async fn collect_data(mut put: mpsc::Receiver<urf::circuit::Sent>, data: mpsc::Sender<Bytes>) {
        while let Some(sent) = put.recv().await {
            if let urf::circuit::Sent::Data(bytes) = sent
                && data.send(bytes).await.is_err()
            {
                break;
            }
        }
    }

    async fn after(millis: u64) {
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }

    #[tokio::test]
    async fn slash_b_hangs_up_the_call_and_goes_back() {
        for bye in ["/B\r", "/bye\r"] {
            let (mut mode, hung_up, _script, _collected) = scripted();
            let mut io = MockIo::new();
            let user = io.feed();
            tokio::spawn(async move {
                after(10).await;
                user.send(Bytes::from(bye)).await.unwrap();
            });
            let mut state = test_state();

            assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
            assert_eq!(io.take_output().await, ["Connected\n"]);
            assert!(hung_up.is_cancelled());
        }
    }

    #[tokio::test]
    async fn data_goes_both_ways_and_a_line_goes_out_with_a_cr() {
        let (mut mode, _far, script, mut collected) = scripted();
        script.send(Ok(Received::Data(Bytes::from("Hello from remote\n")))).await.unwrap();
        let mut io = MockIo::new();
        let user = io.feed();
        tokio::spawn(async move {
            after(10).await;
            user.send(Bytes::from("Hello from user\r")).await.unwrap();
            after(10).await;
            user.send(Bytes::from("/B\r")).await.unwrap();
        });
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(io.take_output().await, ["Connected\n", "Hello from remote\n"]);
        assert_eq!(collected.recv().await.as_deref(), Some(&b"Hello from user\r"[..]));
    }

    #[tokio::test]
    async fn a_line_goes_out_to_the_called_station_in_paclen_sized_pieces() {
        let (mut mode, _far, _script, mut collected) = scripted();
        let mut io = MockIo::new();
        let user = io.feed();
        tokio::spawn(async move {
            after(10).await;
            user.send(Bytes::from("Hello from user\r")).await.unwrap();
            after(10).await;
            user.send(Bytes::from("/B\r")).await.unwrap();
        });
        let mut state = test_state();
        state.paclen.set(std::num::NonZeroU16::new(4).unwrap());

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        let mut pieces = Vec::new();
        for _ in 0..4 {
            pieces.push(collected.recv().await.unwrap());
        }
        assert_eq!(pieces, [&b"Hell"[..], b"o fr", b"om u", b"ser\r"]);
    }

    #[tokio::test]
    async fn a_pair_of_adapters_carries_the_relay_end_to_end() {
        let (near, mut far) = pair(16);
        let mut mode = GatewayMode::new(near, None);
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

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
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

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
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

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(
            io.take_output().await,
            ["Connected\n", "Reset by remote\n", "still here\n", "Disconnected by remote\n"]
        );
    }

    #[tokio::test]
    async fn a_loss_tells_the_operator_and_the_relay_goes_on() {
        let (mut mode, _far, script, _collected) = scripted();
        let mut io = MockIo::new();
        let _user = io.feed();
        tokio::spawn(async move {
            after(10).await;
            let loss = Loss { reason: LossReason::BoundExceeded, detail: String::new() };
            script.send(Ok(Received::Lost(loss))).await.unwrap();
            script.send(Ok(Received::Data(Bytes::from("still here\n")))).await.unwrap();
            script.send(Ok(Received::Closed(Close::normal()))).await.unwrap();
        });
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(
            io.take_output().await,
            [
                "Connected\n",
                "Data lost: bound exceeded\n",
                "still here\n",
                "Disconnected by remote\n"
            ]
        );
    }

    #[tokio::test]
    async fn a_circuit_that_is_gone_says_so_and_goes_back() {
        let (mut mode, _far, script, _collected) = scripted();
        let mut io = MockIo::new();
        let _user = io.feed();
        drop(script);
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(io.take_output().await, ["Connected\n", "Station gone\n"]);
    }

    #[tokio::test]
    async fn the_caller_hanging_up_ends_the_call_and_the_session() {
        let (mut mode, hung_up, _script, _collected) = scripted();
        let mut io = MockIo::with_input(vec![]);
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
        assert!(hung_up.is_cancelled());
    }

    /// A State whose idle timeout has already expired: a 1-second
    /// timeout with `last_activity` backdated 2 seconds.
    fn expired_state() -> State {
        let mut state = test_state();
        state.idle_timeout = Duration::from_secs(1);
        state.last_activity = tokio::time::Instant::now() - Duration::from_secs(2);
        state
    }

    /// The user's telnet session should survive a gateway timeout —
    /// they should see "Timeout" and get their node prompt back, not
    /// have their TCP connection closed.
    #[tokio::test]
    async fn an_idle_timeout_hangs_up_the_call_and_goes_back() {
        let (mut mode, hung_up, _script, _collected) = scripted();
        let mut io = MockIo::new();
        let _user = io.feed();
        let mut state = expired_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(io.take_output().await, ["Connected\n", "Timeout\n"]);
        assert!(hung_up.is_cancelled());
        assert!(state.idle_deadline() > tokio::time::Instant::now());
    }

    #[tokio::test]
    async fn suspend_is_no_op() {
        let (mut mode, _far, _script, _collected) = scripted();
        let mut io = MockIo::new();
        mode.suspend(io.tty());
    }
}
