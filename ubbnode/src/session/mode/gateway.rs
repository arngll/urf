// SPDX-License-Identifier: ISC

//! Gateway session mode.
//!
//! Design: [session-modes](/docs/ubbnode/design/session-modes.md)
//!
//! [`GatewayMode`] implements [`Mode`] for outbound calls.  It handles the
//! exit commands (`/B`, `/BYE`) itself, and sends all other input to the
//! remote station with a trailing CR.

use urf::circuit::{Close, Loss, Queued, Reason, Received, Reset};

use crate::calls::Placed;
use crate::session::State;
use urf_term::{LINE_TOO_LONG, Tty, Typed};

use super::{Leave, Mode};
use async_trait::async_trait;

/// Gateway session mode — bidirectional relay to a remote station.
///
/// Each outbound call gets a new instance, which is not cached.
///
/// User input is read a line at a time with `read_line`.  The CR added to
/// each line follows the AX.25 and NET/ROM convention.
pub(crate) struct GatewayMode {
    placed: Placed,
}

impl GatewayMode {
    pub(crate) fn new(placed: Placed) -> Self {
        Self { placed }
    }

    async fn connected(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        if tty.send("Connected\n").await.is_err() {
            self.placed.circuit.disconnect();
            return None;
        }
        self.relay(tty, state).await
    }

    /// Relay data in both directions until the user leaves, the call ends,
    /// or the session is idle for too long.  Returns the transition to
    /// make.
    async fn relay(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        let mut output = state.output_once_quiet(tty);
        let circuit = self.placed.circuit.sender();
        let mut typed = Queued::default();
        loop {
            let idle_deadline = state.idle_deadline();
            let all_sent = typed.is_empty();
            tokio::select! {
                () = typed.send(&circuit), if !all_sent => {}

                line = tty.read_line(), if all_sent => {
                    match line {
                        Ok(Typed::Line(line)) => {
                            state.touch();
                            let text = String::from_utf8_lossy(&line);
                            let trimmed = text.trim();
                            if super::is_bye(trimmed) {
                                self.placed.circuit.disconnect();
                                log::debug!("gateway relay: user /B → back");
                                return Some(Leave::Back);
                            }
                            let mut data = line.to_vec();
                            data.push(b'\r');
                            for piece in state.paclen.pieces(&data) {
                                typed.push(piece);
                            }
                        }
                        Ok(Typed::TooLong) => {
                            state.touch();
                            if tty.send(LINE_TOO_LONG).await.is_err() {
                                log::debug!("gateway relay: tty.send error → None");
                                return None;
                            }
                            output = state.output_once_quiet(tty);
                        }
                        Err(e) => {
                            self.placed.circuit.disconnect();
                            log::debug!("gateway relay: tty.read_line error: {e} → None");
                            return None;
                        }
                    }
                }

                received = self.placed.circuit.recv() => {
                    match received {
                        Received::Data(data) => {
                            state.touch();
                            if tty.send_bytes(&data).await.is_err() {
                                log::debug!("gateway relay: tty.send error → None");
                                return None;
                            }
                        }
                        Received::Reset(reset) => {
                            if tty.send(&was_reset(&reset)).await.is_err() {
                                log::debug!("gateway relay: tty.send error → None");
                                return None;
                            }
                        }
                        Received::Lost(loss) => {
                            if tty.send(&was_lost(loss)).await.is_err() {
                                log::debug!("gateway relay: tty.send error → None");
                                return None;
                            }
                        }
                        Received::Terminal(_) => {}
                        Received::Closed(close) => {
                            let _ = tty.send(&disconnected(&close)).await;
                            log::debug!("gateway relay: Disconnected → back");
                            return Some(Leave::Back);
                        }
                    }
                    output = state.output_once_quiet(tty);
                }

                () = output.moved() => state.touch(),

                () = tokio::time::sleep_until(idle_deadline) => {
                    self.placed.circuit.disconnect();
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
        Reason::Normal | Reason::Cleared { cause: 0, local: false, .. }
            if close.detail.is_empty() =>
        {
            "Disconnected by remote\n".to_owned()
        }
        _ => format!("Disconnected: {close}\n"),
    }
}

fn was_reset(reset: &Reset) -> String {
    format!("Reset {reset}\n")
}

fn was_lost(loss: Loss) -> String {
    format!("Data lost: {loss}\n")
}

#[async_trait]
impl Mode for GatewayMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        let left = self.connected(tty, state).await;
        self.placed.ended().await;
        log::debug!("gateway run: relay returned {left:?}");
        left
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bytes::Bytes;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use super::*;

    use crate::calls::{Calls, Placed, Transmit, sources};
    use crate::session::mock_io::MockIo;
    use crate::test_util::{test_state, within_an_hour};
    use urf::circuit::Circuit;
    use urf::circuit::ResetReason;
    use urf::circuit::Sender;
    use urf::circuit::pair;
    use urf::circuit::testing::{Script, Scripted};
    use urf::station::testing::id;

    fn scripted() -> (GatewayMode, CancellationToken, Script, mpsc::Receiver<Bytes>) {
        let (script, received) = mpsc::channel(16);
        let (sent, put) = mpsc::channel(16);
        let (data, collected) = mpsc::channel(16);
        tokio::spawn(collect_data(put, data));
        let hung_up = CancellationToken::new();
        let far = Circuit::new(Sender::new(sent, hung_up.clone()), Box::new(Scripted(received)));
        (GatewayMode::new(Placed::from(far)), hung_up, script, collected)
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
        script.send(Received::Data(Bytes::from("Hello from remote\n"))).await.unwrap();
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
    async fn a_line_too_long_does_not_go_out_and_the_call_goes_on() {
        let (mut mode, _far, _script, mut collected) = scripted();
        let mut io = MockIo::new();
        let user = io.feed();
        user.send(Bytes::from("x".repeat(5000) + "\rnext\r/B\r")).await.unwrap();
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(
            io.take_output().await,
            ["Connected\n", "*** That line is too long and was not taken.\n"]
        );
        assert_eq!(collected.recv().await.as_deref(), Some(&b"next\r"[..]));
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
        let mut mode = GatewayMode::new(Placed::from(near));
        let mut io = MockIo::new();
        let user = io.feed();
        tokio::spawn(async move {
            after(10).await;
            user.send(Bytes::from("hello\r")).await.unwrap();
            let heard = far.recv().await;
            assert_eq!(heard, Received::Data(Bytes::from("hello\r")));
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

    #[tokio::test(start_paused = true)]
    async fn the_called_station_is_heard_while_its_circuit_has_no_room_for_what_the_user_types() {
        let (near, mut far) = pair(1);
        let mut mode = GatewayMode::new(Placed::from(near));
        let mut io = MockIo::new();
        let user = io.feed();
        let called = tokio::spawn(async move {
            user.send(Bytes::from("one\rtwo\rthree\r")).await.unwrap();
            after(1000).await;
            for line in ["four\n", "five\n", "six\n"] {
                let sent = far.send(Bytes::from(line));
                tokio::time::timeout(Duration::from_secs(60), sent).await.unwrap().unwrap();
            }
            for line in ["one\r", "two\r", "three\r"] {
                assert_eq!(far.recv().await, Received::Data(Bytes::from(line)));
            }
            user
        });
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        called.await.unwrap();
        assert_eq!(
            io.take_output().await,
            ["Connected\n", "four\n", "five\n", "six\n", "Disconnected by remote\n"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_called_station_said_before_it_hung_up_is_shown_to_a_user_who_goes_on_typing()
    {
        let (near, far) = pair(16);
        for _ in 0..16 {
            far.send(Bytes::from("line\n")).await.unwrap();
        }
        drop(far);
        let mut mode = GatewayMode::new(Placed::from(near));
        let mut io = MockIo::new();
        let user = io.feed();
        user.send(Bytes::from("one\rtwo\rthree\r")).await.unwrap();
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        let mut expected = vec!["Connected\n"];
        expected.extend(["line\n"; 16]);
        expected.push("Disconnected by remote\n");
        assert_eq!(io.take_output().await, expected);
    }

    #[tokio::test]
    async fn a_circuit_the_engine_closed_tells_the_operator_why() {
        let (mut mode, _far, script, _collected) = scripted();
        let mut io = MockIo::new();
        let _user = io.feed();
        let close =
            Close { reason: Reason::LinkFailure, detail: "T1 retries exhausted".to_owned() };
        script.send(Received::Closed(close)).await.unwrap();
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
            script.send(Received::Reset(reset)).await.unwrap();
            script.send(Received::Data(Bytes::from("still here\n"))).await.unwrap();
            script.send(Received::Closed(Close::normal())).await.unwrap();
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
            let loss = Loss::BoundExceeded;
            script.send(Received::Lost(loss)).await.unwrap();
            script.send(Received::Data(Bytes::from("still here\n"))).await.unwrap();
            script.send(Received::Closed(Close::normal())).await.unwrap();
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

    #[tokio::test(start_paused = true)]
    async fn what_the_called_station_sends_keeps_the_call_from_going_idle() {
        let (mut mode, hung_up, script, _collected) = scripted();
        let mut io = MockIo::new();
        let _user = io.feed();
        tokio::spawn(async move {
            for line in ["one\n", "two\n", "three\n"] {
                tokio::time::sleep(Duration::from_secs(200)).await;
                script.send(Received::Data(Bytes::from(line))).await.unwrap();
            }
            std::future::pending::<()>().await;
        });
        let mut state = test_state();
        state.idle_timeout = Duration::from_secs(300);
        let began = tokio::time::Instant::now();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(began.elapsed().as_secs(), 900);
        assert_eq!(
            io.take_output().await,
            ["Connected\n", "one\n", "two\n", "three\n", "Timeout\n"]
        );
        assert!(hung_up.is_cancelled());
    }

    #[tokio::test(start_paused = true)]
    async fn a_user_who_takes_nothing_goes_idle_at_the_limit_and_the_call_ends() {
        let (mut mode, hung_up, script, _collected) = scripted();
        let mut io = MockIo::taking_nothing();
        let _user = io.feed();
        tokio::spawn(async move {
            while script.send(Received::Data(Bytes::from("line\n"))).await.is_ok() {}
        });
        let mut state = test_state();
        state.idle_timeout = Duration::from_secs(300);
        let began = tokio::time::Instant::now();

        assert_eq!(within_an_hour(mode.run(io.tty(), &mut state)).await, None);
        assert_eq!(began.elapsed().as_secs(), 300);
        assert!(hung_up.is_cancelled());
    }

    #[tokio::test]
    async fn a_call_leaves_its_session_once_the_user_leaves_it() {
        let sessions = userd::test_util::sessions();
        let opened = sessions.open(&crate::test_util::opening("KZ2X-7", None)).await.unwrap();
        let (answered, mut calls) = mpsc::channel(1);
        let packet = urf::packetd::testing::Double {
            status: Some(urf::transport::Status::default()),
            ..urf::packetd::testing::Double::answering(answered)
        }
        .protocol();
        let from = id("KZ2X-7");
        let sources = sources(from, Transmit::Proved, &std::collections::BTreeSet::new());
        let seat = Some(opened.seat.clone());
        let calling = Calls::new(from, sources, std::sync::Arc::new(packet), seat);
        let to = urf::transport::Called::Netrom { dst: id("VK2DOT") };
        let mut mode = GatewayMode::new(calling.place(to).await.unwrap());
        let _far = calls.recv().await.unwrap();
        assert!(sessions.list().await.unwrap()[0].placed.is_some());

        let mut io = MockIo::new();
        io.feed().send(Bytes::from("/B\r")).await.unwrap();
        assert_eq!(mode.run(io.tty(), &mut test_state()).await, Some(Leave::Back));
        assert_eq!(sessions.list().await.unwrap()[0].placed, None);
    }
}
