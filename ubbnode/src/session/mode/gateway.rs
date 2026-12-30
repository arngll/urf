// SPDX-License-Identifier: ISC

//! Gateway session mode.
//!
//! Design: [session-modes](/docs/ubbnode/design/session-modes.md)
//!
//! [`GatewayMode`] implements [`Mode`] for outbound calls.  It handles the
//! exit commands (`/B`, `/BYE`) itself, and sends every other line to the
//! remote station with a trailing CR.

use urf::circuit::{Close, Queued, Reason, Received, Reset, loss_shown, reset_shown};

use crate::calls::Placed;
use crate::session::{CallersCircuit, Paclen, State};
use urf_term::{LINE_TOO_LONG, LineOrKey, Tty};

use super::relay::{self, FarEnd, Then};
use super::{Leave, Mode};
use async_trait::async_trait;

/// Gateway session mode — bidirectional relay to a remote station.
///
/// Each outbound call gets a new instance, which is not cached.
///
/// User input is read a line at a time with `read_line_or_key`.  The CR
/// added to each line follows the AX.25 and NET/ROM convention.
pub(crate) struct GatewayMode {
    placed: Option<Placed>,
}

impl GatewayMode {
    pub(crate) fn new(placed: Placed) -> Self {
        Self { placed: Some(placed) }
    }
}

struct Call {
    placed: Placed,
    typed: Queued,
    paclen: Paclen,
    caller: Option<CallersCircuit>,
    reset: Option<Reset>,
}

enum Heard {
    Called(Received),
    CallerReset,
    PassedOn(Reset),
    Nothing,
}

impl Call {
    async fn hear(&mut self) -> Heard {
        let sender = self.placed.circuit.sender();
        let all_sent = self.typed.is_empty();
        tokio::select! {
            () = self.typed.send(&sender), if !all_sent => Heard::Nothing,
            received = self.placed.circuit.recv() => Heard::Called(received),
            () = was_reset(&mut self.caller) => Heard::CallerReset,
        }
    }
}

async fn was_reset(caller: &mut Option<CallersCircuit>) {
    match caller {
        Some(caller) => caller.was_reset().await,
        None => std::future::pending().await,
    }
}

impl FarEnd for Call {
    type Heard = Heard;
    type Typed = LineOrKey;

    fn takes_typing(&self) -> bool {
        self.typed.is_empty()
    }

    async fn read(tty: &mut Tty) -> Result<LineOrKey, urf_term::Error> {
        tty.read_line_or_key().await
    }

    async fn next(&mut self) -> Heard {
        let Some(reset) = &self.reset else { return self.hear().await };
        if let Some(caller) = &self.caller {
            caller.reset().await;
        }
        Heard::PassedOn(reset.clone())
    }

    fn heard(&mut self, heard: Heard) -> Then {
        match heard {
            Heard::Called(Received::Data(data)) => Then::Show(Some(data.to_vec().into())),
            Heard::Called(Received::Reset(reset)) => {
                self.reset = Some(reset);
                Then::Show(None)
            }
            Heard::PassedOn(reset) => {
                self.reset = None;
                Then::Show(Some((reset_shown(reset) + "\n").into()))
            }
            Heard::Called(Received::Lost(loss)) => {
                Then::Show(Some((loss_shown(loss) + "\n").into()))
            }
            Heard::Called(Received::Closed(close)) => Then::End(disconnected(&close).into()),
            Heard::CallerReset => {
                self.typed.push_reset();
                Then::Show(None)
            }
            Heard::Called(Received::Terminal(_)) | Heard::Nothing => Then::Show(None),
        }
    }

    async fn typed(&mut self, typed: LineOrKey) -> Then {
        let octets = match typed {
            LineOrKey::Line(line) if super::is_bye(&line) => {
                return Then::Leave(Some(Leave::Back));
            }
            LineOrKey::Line(line) => [&line[..], b"\r"].concat(),
            LineOrKey::Key { typed, key } => [&typed[..], &[key]].concat(),
            LineOrKey::TooLong => return Then::Show(Some(LINE_TOO_LONG.into())),
        };
        for piece in self.paclen.pieces(&octets) {
            self.typed.push(piece);
        }
        Then::Show(None)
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

#[async_trait]
impl Mode for GatewayMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Leave> {
        let placed = self.placed.take()?;
        let mut call = Call {
            placed,
            typed: Queued::default(),
            paclen: state.paclen.clone(),
            caller: state.callers_circuit(),
            reset: None,
        };
        let left = match state.say(tty, "Connected\n").await {
            Ok(()) => relay::relay(&mut call, tty, state).await,
            Err(_) => None,
        };
        call.placed.leave().await;
        log::debug!("gateway run: relay returned {left:?}");
        left
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bytes::Bytes;
    use stationd_session::tty;
    use tokio::sync::{broadcast, mpsc, watch};
    use tokio::time::Instant;
    use tokio_util::sync::CancellationToken;

    use super::*;

    use crate::calls::{Calls, Placed, Transmit, sources};
    use crate::session::mock_io::MockIo;
    use crate::test_util::{test_state, within_an_hour};
    use urf::circuit::Circuit;
    use urf::circuit::IdleLimit;
    use urf::circuit::pair;
    use urf::circuit::testing::{Script, Scripted};
    use urf::circuit::{Loss, ResetReason};
    use urf::circuit::{Sender, Sent};
    use urf::packet::Handle;
    use urf::packet::calls::Figures;
    use urf::packet::double::example::{netrom_established, node_identity};
    use urf::packet::double::{Double, Recorder, channel};
    use urf::station::testing::id;

    fn scripted() -> (GatewayMode, CancellationToken, Script, mpsc::Receiver<Bytes>) {
        let (script, received) = mpsc::channel(16);
        let (sent, put) = mpsc::channel(16);
        let (data, collected) = mpsc::channel(16);
        let hung_up = CancellationToken::new();
        tokio::spawn(hung_up.clone().run_until_cancelled_owned(collect_data(put, data)));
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
            within_an_hour(hung_up.cancelled()).await;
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

    async fn sent_when_the_user_types(typed: &'static [u8], pieces: usize) -> Vec<Bytes> {
        let (mut mode, _far, _script, mut collected) = scripted();
        let mut io = MockIo::new();
        let user = io.feed();
        let mut state = test_state();
        state.paclen.set(std::num::NonZeroU16::new(8).unwrap());
        user.send(Bytes::from_static(typed)).await.unwrap();
        let calling = tokio::spawn(async move { mode.run(io.tty(), &mut state).await });
        let mut sent = Vec::new();
        for _ in 0..pieces {
            sent.push(within_an_hour(collected.recv()).await.unwrap());
        }
        user.send(Bytes::from_static(b"/B\r")).await.unwrap();
        assert_eq!(calling.await.unwrap(), Some(Leave::Back));
        assert_eq!(collected.recv().await, None);
        sent
    }

    #[tokio::test]
    async fn each_of_the_four_keys_goes_out_at_once_and_alone_when_nothing_was_typed_before_it() {
        let sent = sent_when_the_user_types(b"\x03\x04\x1a\x1c", 4).await;
        assert_eq!(sent, [&b"\x03"[..], b"\x04", b"\x1a", b"\x1c"]);
    }

    #[tokio::test]
    async fn what_was_typed_before_a_key_goes_out_with_it_in_paclen_sized_pieces_without_a_cr() {
        let sent = sent_when_the_user_types(b"sleep 100\x03", 2).await;
        assert_eq!(sent, [&b"sleep 10"[..], b"0\x03"]);
    }

    #[tokio::test]
    async fn ctrl_z_and_then_enter_goes_out_as_ctrl_z_and_a_cr() {
        let sent = sent_when_the_user_types(b"\x1a\r", 2).await;
        assert_eq!(sent, [&b"\x1a"[..], b"\r"]);
    }

    #[tokio::test]
    async fn slash_b_and_then_ctrl_c_goes_out_and_does_not_hang_up() {
        let sent = sent_when_the_user_types(b"/B\x03", 1).await;
        assert_eq!(sent, [&b"/B\x03"[..]]);
    }

    #[tokio::test]
    async fn another_control_character_waits_for_the_end_of_its_line() {
        let sent = sent_when_the_user_types(b"\x1b[A\r", 1).await;
        assert_eq!(sent, [&b"\x1b[A\r"[..]]);
    }

    #[tokio::test]
    async fn ctrl_c_stays_in_the_line_once_the_call_is_over() {
        let (mut mode, _far, _script, _collected) = scripted();
        let mut io = MockIo::new();
        let user = io.feed();
        user.send(Bytes::from_static(b"\x03/B\rNODES\x03\r")).await.unwrap();
        assert_eq!(mode.run(io.tty(), &mut test_state()).await, Some(Leave::Back));
        let line = Bytes::from_static(b"NODES\x03");
        assert_eq!(io.tty().read_line().await, Ok(urf_term::Typed::Line(line)));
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
            [
                "Connected\n",
                "*** Reset (by remote); text may be missing.\n",
                "still here\n",
                "Disconnected by remote\n"
            ]
        );
    }

    struct Caller {
        state: State,
        sent: mpsc::Receiver<Sent>,
        resets: watch::Sender<u64>,
    }

    fn caller_on_a_circuit(room: usize) -> Caller {
        let (to_caller, sent) = mpsc::channel(room);
        let (resets, heard) = watch::channel(0);
        let sender = Sender::new(to_caller, CancellationToken::new());
        let circuit = Some(CallersCircuit::new(sender, heard));
        Caller { state: test_state().on_circuit(circuit), sent, resets }
    }

    #[tokio::test]
    async fn a_reset_of_the_call_starts_the_callers_link_over_before_the_caller_is_told() {
        let (mut mode, _far, script, _collected) = scripted();
        let Caller { state, mut sent, resets: _resets } = caller_on_a_circuit(1);
        let mut io = MockIo::new();
        let _user = io.feed();
        let written = io.output_handle();
        let circuit = state.callers_circuit().unwrap();
        circuit.reset().await;
        let running = tokio::spawn(async move {
            let mut state = state;
            mode.run(io.tty(), &mut state).await
        });
        let reset = Reset { reason: ResetReason::Remote, detail: String::new() };
        script.send(Received::Reset(reset)).await.unwrap();
        after(50).await;
        assert_eq!(written.lock().unwrap().concat(), b"Connected\n");

        assert!(matches!(sent.recv().await, Some(Sent::Reset)));
        assert!(matches!(sent.recv().await, Some(Sent::Reset)));
        script.send(Received::Closed(Close::normal())).await.unwrap();
        assert_eq!(running.await.unwrap(), Some(Leave::Back));
        assert_eq!(
            written.lock().unwrap().concat(),
            b"Connected\n*** Reset (by remote); text may be missing.\nDisconnected by remote\n"
        );
    }

    #[tokio::test]
    async fn a_reset_of_the_callers_link_resets_the_call_after_what_the_caller_had_typed() {
        let (put, mut to_call) = mpsc::channel(16);
        let (script, received) = mpsc::channel(16);
        let far =
            Circuit::new(Sender::new(put, CancellationToken::new()), Box::new(Scripted(received)));
        let mut mode = GatewayMode::new(Placed::from(far));
        let Caller { state, sent: _sent, resets } = caller_on_a_circuit(1);
        resets.send_modify(|heard| *heard += 1);
        let mut io = MockIo::new();
        let user = io.feed();
        let running = tokio::spawn(async move {
            let mut state = state;
            mode.run(io.tty(), &mut state).await
        });
        user.send(Bytes::from("before\r")).await.unwrap();
        assert!(matches!(to_call.recv().await, Some(Sent::Data(data)) if data == "before\r"));
        assert!(matches!(to_call.recv().await, Some(Sent::Flush(_))));
        resets.send_modify(|heard| *heard += 1);
        assert!(matches!(to_call.recv().await, Some(Sent::Reset)));
        user.send(Bytes::from("after\r")).await.unwrap();
        assert!(matches!(to_call.recv().await, Some(Sent::Data(data)) if data == "after\r"));

        script.send(Received::Closed(Close::normal())).await.unwrap();
        drop(to_call);
        assert_eq!(running.await.unwrap(), Some(Leave::Back));
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_called_station_says_is_flushed_to_the_caller_at_once() {
        let (mut mode, _far, script, _collected) = scripted();
        let (put, mut to_caller) = mpsc::channel(16);
        let (_typed, typing) = mpsc::channel(1);
        let caller =
            Circuit::new(Sender::new(put, CancellationToken::new()), Box::new(Scripted(typing)));
        let attached = tty::attach(caller, tty::Terminal::radio());
        let mut callers_tty = Tty::new(attached.reader, attached.writer);
        let mut state = test_state();
        let began = tokio::time::Instant::now();
        let hears = async {
            after(3000).await;
            script.send(Received::Data(Bytes::from("name? "))).await.unwrap();
            loop {
                match to_caller.recv().await {
                    Some(Sent::Data(data)) if data == "name? " => break,
                    Some(Sent::Data(_) | Sent::Flush(_)) => {}
                    other => panic!("{other:?}"),
                }
            }
            assert!(matches!(to_caller.recv().await, Some(Sent::Flush(_))));
            assert_eq!(began.elapsed(), Duration::from_secs(3));
        };
        tokio::select! {
            left = mode.run(&mut callers_tty, &mut state) => panic!("{left:?}"),
            () = hears => {}
        }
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
                "*** Text was lost (bound exceeded).\n",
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
        within_an_hour(hung_up.cancelled()).await;
    }

    /// A State whose idle timeout has already expired: a 1-second
    /// timeout with `last_activity` backdated 2 seconds.
    fn expired_state() -> State {
        let mut state = test_state();
        state.idle_limit = IdleLimit::After(Duration::from_secs(1));
        state.last_activity = Instant::now() - Duration::from_secs(2);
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
        within_an_hour(hung_up.cancelled()).await;
        assert!(!state.idle_timeout());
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
        state.idle_limit = IdleLimit::After(Duration::from_secs(300));
        let began = Instant::now();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(began.elapsed().as_secs(), 900);
        assert_eq!(
            io.take_output().await,
            ["Connected\n", "one\n", "two\n", "three\n", "Timeout\n"]
        );
        within_an_hour(hung_up.cancelled()).await;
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
        state.idle_limit = IdleLimit::After(Duration::from_secs(300));
        let began = Instant::now();

        assert_eq!(within_an_hour(mode.run(io.tty(), &mut state)).await, None);
        assert_eq!(began.elapsed().as_secs(), 300);
        within_an_hour(hung_up.cancelled()).await;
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
        let (_, mut far) = calls.recv().await.unwrap();
        tokio::spawn(async move { while !matches!(far.recv().await, Received::Closed(_)) {} });
        assert!(sessions.list().await.unwrap()[0].placed.is_some());

        let mut io = MockIo::new();
        io.feed().send(Bytes::from("/B\r")).await.unwrap();
        assert_eq!(mode.run(io.tty(), &mut test_state()).await, Some(Leave::Back));
        assert_eq!(sessions.list().await.unwrap()[0].placed, None);
    }

    struct Called {
        packetd: Recorder,
        _calls: Calls,
        mode: GatewayMode,
    }

    fn going_out(unsent: u32) -> Figures {
        Figures { bytes_sent: 1_000_000, unsent, ..Figures::default() }
    }

    async fn called_through_packetd(figures: Figures) -> Called {
        let (double, packetd) = Double::recording();
        packetd.identity_as(node_identity());
        packetd.netrom_circuits_as(Some(netrom_established()));
        packetd.figures_as(Some(figures));
        let client = Handle::register(channel(double)).await.unwrap();
        let packet = urf::packetd::Protocol::over(client, broadcast::channel(4).0).await;
        let from = id("KZ2X-7");
        let sources = sources(from, Transmit::Proved, &std::collections::BTreeSet::new());
        let calls = Calls::new(from, sources, std::sync::Arc::new(packet), None);
        let to = urf::transport::Called::Netrom { dst: id("VK2DOT") };
        let mode = GatewayMode::new(calls.place(to).await.unwrap());
        Called { packetd, _calls: calls, mode }
    }

    async fn says_73_and_leaves(mode: &mut GatewayMode) {
        let mut io = MockIo::new();
        io.feed().send(Bytes::from("73\r/B\r")).await.unwrap();
        let mut state = test_state();
        state.idle_limit = IdleLimit::After(Duration::from_secs(300));
        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_whose_far_end_has_acknowledged_nothing_is_left_to_packetd_at_once() {
        let Called { packetd, mut mode, _calls } = called_through_packetd(going_out(1)).await;
        packetd.hold_closes();
        let began = Instant::now();
        says_73_and_leaves(&mut mode).await;
        assert_eq!(began.elapsed().as_secs(), 0);
        assert_eq!(packetd.written(0), [&b"73\r"[..]]);
        assert_eq!((packetd.aborts(0), packetd.disconnects(0)), (0, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_user_waits_five_seconds_for_packetd_to_take_what_was_typed_to_a_call_they_leave() {
        let Called { packetd, mut mode, _calls } = called_through_packetd(going_out(1)).await;
        packetd.hold_writes();
        let began = Instant::now();
        says_73_and_leaves(&mut mode).await;
        assert_eq!(began.elapsed().as_secs(), 5);
        assert_eq!((packetd.aborts(0), packetd.disconnects(0)), (0, 0));

        packetd.take_writes();
        after(1000).await;
        assert_eq!(packetd.written(0), [&b"73\r"[..]]);
        assert_eq!((packetd.aborts(0), packetd.disconnects(0)), (0, 1));
    }
}
