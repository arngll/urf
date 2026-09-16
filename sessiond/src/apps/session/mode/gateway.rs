// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Gateway session mode.
//!
//! Design: [session-modes](/docs/design/session-modes.md)
//!
//! [`GatewayMode`] implements [`Mode`] for outbound L4 connects.
//! It bridges between the session's IO adapter and an L4 transport
//! session via two channels: incoming session events arrive on
//! `event_rx`, and user data/disconnect commands are forwarded to
//! `cmd_tx`.  The mode handles exit commands (`/B`, `/BYE`) locally;
//! all other input is forwarded as data with a trailing CR.
//!
//! The mode has two phases:
//!
//! 1. **Setup** — waits for a `Connected` event from the transport
//!    layer.  The user can abort with `/B` during this wait, and
//!    data arriving before connection is relayed to the user.
//!
//! 2. **Relay** — bidirectional line-oriented data relay until the
//!    user exits (`/B`), the remote disconnects, or the session
//!    times out.

use std::future::Future;
use std::pin::Pin;

use crate::core::sessions::SessionEvent;
use crate::protocol::transport::{Close, Reason, Reset};
use tokio::sync::mpsc;

use crate::apps::session::{Io, State};

use super::{Mode, Next};

/// Command from GatewayMode to the L4 session bridge.
///
/// The bridge task (constructed by the session factory) translates
/// these into actual L4 mux calls.  GatewayMode never touches the
/// L4 mux directly.
pub enum GatewayCmd {
    /// Send data to the remote station.
    Data(Vec<u8>),
    /// Disconnect the L4 session.
    Disconnect,
}

/// Gateway session mode — bidirectional relay to a remote station.
///
/// Ephemeral (not cached) — each outbound connect creates a fresh
/// instance.  Constructed with pre-connected channels: incoming
/// events from the L4 session and a command channel for outgoing
/// data/disconnect.
///
/// The mode is line-oriented (cooked): user input is read via
/// `read_line`, and `/B` exits cleanly.  Data sent to the remote
/// has a trailing CR appended (matching AX.25/NET/ROM convention).
pub struct GatewayMode {
    /// Incoming events from the L4 session.
    event_rx: mpsc::Receiver<SessionEvent>,
    /// Sender for commands to the L4 session bridge.
    cmd_tx: mpsc::Sender<GatewayCmd>,
}

impl GatewayMode {
    /// Create a new gateway mode with pre-connected channels.
    ///
    /// - `event_rx`: channel delivering session events from the
    ///   transport layer (Connected, Data, Disconnected, etc.).
    /// - `cmd_tx`: channel for sending data and disconnect commands
    ///   to the L4 session bridge.
    pub fn new(event_rx: mpsc::Receiver<SessionEvent>, cmd_tx: mpsc::Sender<GatewayCmd>) -> Self {
        Self { event_rx, cmd_tx }
    }

    /// Send a command to the L4 bridge, returning `Err` if the
    /// bridge is gone.
    async fn send_cmd(&self, cmd: GatewayCmd) -> Result<(), ()> {
        self.cmd_tx.send(cmd).await.map_err(|_| ())
    }

    /// Setup phase: wait for the L4 connection to be established.
    ///
    /// Multiplexes between user input, incoming events, and idle
    /// timeout using `tokio::select!`.  Returns `Ok(())` when the
    /// connection is established, or `Err(transition)` to leave.
    async fn setup<I: Io>(&mut self, io: &mut I, state: &mut State) -> Result<(), Option<Next>> {
        loop {
            let idle_deadline = tokio::time::Instant::now() + state.remaining_idle_time();
            tokio::select! {
                line = io.read_line() => {
                    match line {
                        Ok(line) => {
                            state.touch();
                            let text = String::from_utf8_lossy(&line);
                            let trimmed = text.trim();
                            if trimmed.eq_ignore_ascii_case("/B")
                                || trimmed.eq_ignore_ascii_case("/BYE")
                            {
                                let _ = self.send_cmd(GatewayCmd::Disconnect).await;
                                return Err(Some(Next::Node));
                            }
                            // Forward user input as data with trailing CR.
                            let mut data = line.to_vec();
                            data.push(b'\r');
                            if self.send_cmd(GatewayCmd::Data(data)).await.is_err() {
                                let _ = io.send("Station gone\n").await;
                                return Err(Some(Next::Node));
                            }
                        }
                        Err(_) => {
                            let _ = self.send_cmd(GatewayCmd::Disconnect).await;
                            return Err(None);
                        }
                    }
                }

                event = self.event_rx.recv() => {
                    match event {
                        Some(SessionEvent::Connected { .. }) => {
                            let _ = io.send("Connected\n").await;
                            log::debug!("gateway setup: Connected → entering relay");
                            return Ok(());
                        }
                        Some(SessionEvent::ConnectFailed { reason }) => {
                            let _ = io.send(&format!("Connect failed: {reason}\n")).await;
                            return Err(Some(Next::Node));
                        }
                        Some(SessionEvent::Data(data)) => {
                            let text = String::from_utf8_lossy(&data);
                            if io.send(&text).await.is_err() {
                                return Err(None);
                            }
                        }
                        Some(SessionEvent::Reset(reset)) => {
                            if io.send(&was_reset(&reset)).await.is_err() {
                                return Err(None);
                            }
                        }
                        Some(SessionEvent::Disconnected(close)) => {
                            let _ = io.send(&disconnected(&close)).await;
                            return Err(Some(Next::Node));
                        }
                        None => {
                            let _ = io.send("Station gone\n").await;
                            return Err(Some(Next::Node));
                        }
                    }
                }

                () = tokio::time::sleep_until(idle_deadline) => {
                    let _ = self.send_cmd(GatewayCmd::Disconnect).await;
                    let _ = io.send("Timeout\n").await;
                    return Err(Some(Next::Node));
                }
            }
        }
    }

    /// Relay phase: bidirectional data relay.
    ///
    /// Multiplexes between user input, incoming data, and idle
    /// timeout.  Returns the mode transition when the relay ends.
    async fn relay<I: Io>(&mut self, io: &mut I, state: &mut State) -> Option<Next> {
        loop {
            let idle_deadline = tokio::time::Instant::now() + state.remaining_idle_time();
            tokio::select! {
                line = io.read_line() => {
                    match line {
                        Ok(line) => {
                            state.touch();
                            let text = String::from_utf8_lossy(&line);
                            let trimmed = text.trim();
                            if trimmed.eq_ignore_ascii_case("/B")
                                || trimmed.eq_ignore_ascii_case("/BYE")
                            {
                                let _ = self.send_cmd(GatewayCmd::Disconnect).await;
                                log::debug!("gateway relay: user /B → Node");
                                return Some(Next::Node);
                            }
                            let mut data = line.to_vec();
                            data.push(b'\r');
                            if self.send_cmd(GatewayCmd::Data(data)).await.is_err() {
                                let _ = io.send("Station gone\n").await;
                                log::debug!("gateway relay: cmd_tx closed → Node");
                                return Some(Next::Node);
                            }
                        }
                        Err(e) => {
                            let _ = self.send_cmd(GatewayCmd::Disconnect).await;
                            log::debug!("gateway relay: io.read_line error: {e} → None");
                            return None;
                        }
                    }
                }

                event = self.event_rx.recv() => {
                    match event {
                        Some(SessionEvent::Data(data)) => {
                            let text = String::from_utf8_lossy(&data);
                            if io.send(&text).await.is_err() {
                                log::debug!("gateway relay: io.send error → None");
                                return None;
                            }
                        }
                        Some(SessionEvent::Reset(reset)) => {
                            if io.send(&was_reset(&reset)).await.is_err() {
                                log::debug!("gateway relay: io.send error → None");
                                return None;
                            }
                        }
                        Some(SessionEvent::Disconnected(close)) => {
                            let _ = io.send(&disconnected(&close)).await;
                            log::debug!("gateway relay: Disconnected → Node");
                            return Some(Next::Node);
                        }
                        _ => {
                            let _ = io.send("Station gone\n").await;
                            log::debug!("gateway relay: event_rx catch-all → Node");
                            return Some(Next::Node);
                        }
                    }
                }

                () = tokio::time::sleep_until(idle_deadline) => {
                    let _ = self.send_cmd(GatewayCmd::Disconnect).await;
                    let _ = io.send("Timeout\n").await;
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

impl<I: Io> Mode<I> for GatewayMode {
    fn run<'a>(
        &'a mut self,
        io: &'a mut I,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(async move {
            if let Err(transition) = self.setup(io, state).await {
                log::debug!("gateway run: setup returned Err({transition:?})");
                return transition;
            }

            let result = self.relay(io, state).await;
            log::debug!("gateway run: relay returned {result:?}");
            result
        })
    }

    fn suspend(&mut self, _io: &mut I) {
        // Gateway is ephemeral — no state to preserve.
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use crate::types::keys::SessionKey;
    use crate::types::station;
    use bytes::Bytes;

    use super::*;
    use crate::apps::session::Error;
    use crate::apps::session::mock_io::MockIo;
    use crate::apps::session::mode::Mode;
    use crate::protocol::transport::ResetReason;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), false, id("N7LEM"))
    }

    fn dummy_session_key() -> SessionKey {
        use slotmap::KeyData;
        SessionKey::from(KeyData::from_ffi(1))
    }

    /// Channel-backed IO mock for `tokio::select!` tests.
    ///
    /// Unlike [`MockIo`] (which returns synchronously), this mock's
    /// `read_line` pends until input is available — making
    /// `tokio::select!` deterministic when other branches are ready.
    struct ChannelIo {
        input_rx: mpsc::Receiver<String>,
        output: Arc<Mutex<Vec<String>>>,
    }

    impl ChannelIo {
        fn new(input_rx: mpsc::Receiver<String>) -> Self {
            Self { input_rx, output: Arc::new(Mutex::new(Vec::new())) }
        }

        fn take_output(&self) -> Vec<String> {
            self.output.lock().unwrap().drain(..).collect()
        }
    }

    impl Io for ChannelIo {
        async fn read_line(&mut self) -> Result<bytes::Bytes, Error> {
            self.input_rx.recv().await.map(bytes::Bytes::from).ok_or(Error::Disconnected)
        }

        fn send(&mut self, text: &str) -> impl Future<Output = Result<(), Error>> + Send {
            self.output.lock().unwrap().push(text.to_string());
            async { Ok(()) }
        }

        fn send_raw(&mut self, bytes: &[u8]) -> impl Future<Output = Result<(), Error>> + Send {
            self.output.lock().unwrap().push(String::from_utf8_lossy(bytes).into_owned());
            async { Ok(()) }
        }

        async fn read_raw_bytes(&mut self, _buf: &mut [u8]) -> Result<usize, Error> {
            Ok(0)
        }

        fn set_raw(&mut self, _raw: bool) {}
        fn unread(&mut self, _bytes: &[u8]) {}
    }

    /// Create a GatewayMode with connected channels.
    ///
    /// Returns `(mode, event_tx, cmd_rx)`:
    /// - `event_tx`: send session events to the mode (simulates L4)
    /// - `cmd_rx`: receive commands from the mode (data/disconnect)
    fn make_gateway_mode() -> (GatewayMode, mpsc::Sender<SessionEvent>, mpsc::Receiver<GatewayCmd>)
    {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        let mode = GatewayMode::new(event_rx, cmd_tx);
        (mode, event_tx, cmd_rx)
    }

    // ── Setup phase tests ──────────────────────────────────────

    #[tokio::test]
    async fn setup_connected_proceeds_to_relay() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        // Send Connected, then /B in relay phase to exit cleanly.
        let key = dummy_session_key();
        event_tx.send(SessionEvent::Connected { session_key: key }).await.unwrap();

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            user_tx.send("/B".into()).await.unwrap();
            // Keep event_tx alive so event_rx doesn't close before
            // /B is processed (avoids select non-determinism).
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(event_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output[0], "Connected\n");
    }

    #[tokio::test]
    async fn setup_connect_failed_returns_to_node() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        event_tx.send(SessionEvent::ConnectFailed { reason: "No route".into() }).await.unwrap();

        // Keep user_tx alive so read_line pends.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(user_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output[0], "Connect failed: No route\n");
    }

    #[tokio::test]
    async fn setup_slash_b_aborts() {
        let (mut mode, _event_tx, mut cmd_rx) = make_gateway_mode();
        let mut io = MockIo::with_input(vec!["/B"]);
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        // Should have sent a disconnect command.
        let cmd = cmd_rx.try_recv().unwrap();
        assert!(matches!(cmd, GatewayCmd::Disconnect));
    }

    #[tokio::test]
    async fn setup_slash_bye_aborts() {
        let (mut mode, _event_tx, mut cmd_rx) = make_gateway_mode();
        let mut io = MockIo::with_input(vec!["/bye"]);
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let cmd = cmd_rx.try_recv().unwrap();
        assert!(matches!(cmd, GatewayCmd::Disconnect));
    }

    #[tokio::test]
    async fn setup_remote_disconnect_returns_to_node() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        event_tx.send(SessionEvent::Disconnected(Close::normal())).await.unwrap();

        // Keep user_tx alive so read_line pends (not immediately ready).
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(user_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output[0], "Disconnected by remote\n");
    }

    #[tokio::test]
    async fn a_circuit_the_engine_closed_tells_the_operator_why() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        let close =
            Close { reason: Reason::LinkFailure, detail: "T1 retries exhausted".to_owned() };
        event_tx.send(SessionEvent::Disconnected(close)).await.unwrap();

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(user_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output[0], "Disconnected: link failure: T1 retries exhausted\n");
    }

    #[tokio::test]
    async fn setup_data_before_connected_relayed() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        // Data arrives before Connected (e.g., banner from remote).
        event_tx.send(SessionEvent::Data(Bytes::from("Welcome\n"))).await.unwrap();
        event_tx.send(SessionEvent::Connected { session_key: dummy_session_key() }).await.unwrap();

        // After setup, send /B to exit relay.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            user_tx.send("/B".into()).await.unwrap();
            // Keep event_tx alive until /B is processed.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(event_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output[0], "Welcome\n");
        assert_eq!(output[1], "Connected\n");
    }

    #[tokio::test]
    async fn setup_user_input_forwarded() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, mut cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        // User types something, then Connected arrives, then /B.
        user_tx.send("Hello".into()).await.unwrap();

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            event_tx
                .send(SessionEvent::Connected { session_key: dummy_session_key() })
                .await
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            user_tx.send("/B".into()).await.unwrap();
            // Keep event_tx alive until /B is processed.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(event_tx);
        });

        mode.run(&mut io, &mut state).await;

        // User input should have been forwarded as data with trailing CR.
        let cmd = cmd_rx.try_recv().unwrap();
        match cmd {
            GatewayCmd::Data(data) => {
                assert_eq!(data, b"Hello\r");
            }
            _ => panic!("expected Data command"),
        }
    }

    #[tokio::test]
    async fn setup_station_gone_returns_to_node() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        // Drop event_tx — station is gone.
        drop(event_tx);

        // Keep user_tx alive so read_line pends.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(user_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert_eq!(output[0], "Station gone\n");
    }

    // ── Relay phase tests ──────────────────────────────────────

    #[tokio::test]
    async fn relay_slash_b_returns_to_node() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, mut cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        // Establish connection, then /B.
        event_tx.send(SessionEvent::Connected { session_key: dummy_session_key() }).await.unwrap();

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            user_tx.send("/B".into()).await.unwrap();
            // Keep event_tx alive so event_rx doesn't close before
            // /B is processed (avoids select non-determinism).
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(event_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        // Should have sent a disconnect command.
        let cmd = cmd_rx.try_recv().unwrap();
        assert!(matches!(cmd, GatewayCmd::Disconnect));
    }

    #[tokio::test]
    async fn relay_data_forwarded_both_directions() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, mut cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        // Establish connection.
        event_tx.send(SessionEvent::Connected { session_key: dummy_session_key() }).await.unwrap();

        let event_tx_clone = event_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            // Remote sends data.
            event_tx_clone
                .send(SessionEvent::Data(Bytes::from("Hello from remote\n")))
                .await
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            // User sends data.
            user_tx.send("Hello from user".into()).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            // Exit cleanly.
            user_tx.send("/B".into()).await.unwrap();
            // Keep event_tx alive until /B is processed.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(event_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        // First output: "Connected\n", second: remote data.
        assert!(output.contains(&"Connected\n".to_string()));
        assert!(output.contains(&"Hello from remote\n".to_string()));

        // User data forwarded with trailing CR.
        let cmd = cmd_rx.try_recv().unwrap();
        match cmd {
            GatewayCmd::Data(data) => {
                assert_eq!(data, b"Hello from user\r");
            }
            _ => panic!("expected Data command"),
        }
    }

    #[tokio::test]
    async fn relay_remote_disconnect_returns_to_node() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        // Establish connection, then remote disconnects.
        event_tx.send(SessionEvent::Connected { session_key: dummy_session_key() }).await.unwrap();

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            event_tx.send(SessionEvent::Disconnected(Close::normal())).await.unwrap();
            // Keep user_tx alive so IO doesn't error.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(user_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert!(output.contains(&"Disconnected by remote\n".to_string()));
    }

    #[tokio::test]
    async fn a_reset_tells_the_operator_and_the_relay_goes_on() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        event_tx.send(SessionEvent::Connected { session_key: dummy_session_key() }).await.unwrap();

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            let reset = Reset { reason: ResetReason::Remote, detail: String::new() };
            event_tx.send(SessionEvent::Reset(reset)).await.unwrap();
            event_tx.send(SessionEvent::Data(Bytes::from("still here\n"))).await.unwrap();
            event_tx.send(SessionEvent::Disconnected(Close::normal())).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(user_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        assert_eq!(
            io.take_output(),
            vec![
                "Connected\n".to_owned(),
                "Reset by remote\n".to_owned(),
                "still here\n".to_owned(),
                "Disconnected by remote\n".to_owned(),
            ]
        );
    }

    #[tokio::test]
    async fn relay_station_gone_returns_to_node() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        // Establish connection, then station gone (channel closes).
        event_tx.send(SessionEvent::Connected { session_key: dummy_session_key() }).await.unwrap();

        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            // Drop event_tx — station gone.
            drop(event_tx);
            // Keep user_tx alive.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(user_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        assert!(output.contains(&"Station gone\n".to_string()));
    }

    // ── Disconnect tests ──────────────────────────────────────

    #[tokio::test]
    async fn disconnect_on_io_exhaustion() {
        let (mut mode, _event_tx, mut cmd_rx) = make_gateway_mode();
        // No input — MockIo returns Disconnected immediately.
        // _event_tx kept alive so event_rx pends (not ready), ensuring
        // read_line wins the select! uncontested.
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, None);
        // Should have sent disconnect.
        let cmd = cmd_rx.try_recv().unwrap();
        assert!(matches!(cmd, GatewayCmd::Disconnect));
    }

    // ── Timeout tests ─────────────────────────────────────────

    /// Helper: create a State whose idle timeout has already expired.
    ///
    /// Sets a 1-second idle timeout, then backdates `last_activity`
    /// by 2 seconds so `remaining_idle_time()` returns `Duration::ZERO`.
    fn expired_state() -> State {
        let mut state = test_state();
        state.idle_timeout_secs = 1;
        state.last_activity = std::time::Instant::now() - std::time::Duration::from_secs(2);
        state
    }

    /// Setup-phase idle timeout must return to node, not kill the session.
    ///
    /// The user's telnet session should survive a gateway timeout —
    /// they should see "Timeout" and get their node prompt back, not
    /// have their TCP connection closed.
    #[tokio::test]
    async fn setup_timeout_returns_to_node() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = expired_state();

        // Keep channels alive so the timeout branch wins the select.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            drop(event_tx);
            drop(user_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(
            result,
            Some(Next::Node),
            "setup timeout should return to node prompt, not kill the session",
        );
        let output = io.take_output();
        assert!(output.iter().any(|s| s.contains("Timeout")), "should show timeout: {output:?}");
    }

    /// Relay-phase idle timeout must return to node, not kill the session.
    #[tokio::test]
    async fn relay_timeout_returns_to_node() {
        let (event_tx, event_rx) = mpsc::channel(16);
        let (cmd_tx, _cmd_rx) = mpsc::channel(16);
        let (user_tx, user_rx) = mpsc::channel(16);

        let mut mode = GatewayMode::new(event_rx, cmd_tx);
        let mut io = ChannelIo::new(user_rx);
        let mut state = test_state();

        // Establish connection first.
        event_tx.send(SessionEvent::Connected { session_key: dummy_session_key() }).await.unwrap();

        // Now expire the idle timeout so the relay times out.
        state.idle_timeout_secs = 1;
        state.last_activity = std::time::Instant::now() - std::time::Duration::from_secs(2);

        // Keep channels alive so the timeout branch wins.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            drop(event_tx);
            drop(user_tx);
        });

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(
            result,
            Some(Next::Node),
            "relay timeout should return to node prompt, not kill the session",
        );
        let output = io.take_output();
        assert!(output.iter().any(|s| s.contains("Timeout")), "should show timeout: {output:?}");
    }

    // ── Suspend test ──────────────────────────────────────────

    #[tokio::test]
    async fn suspend_is_no_op() {
        let (mut mode, _event_tx, _cmd_rx) = make_gateway_mode();
        let mut io = MockIo::new();

        mode.suspend(&mut io);
        // No panic, no side effects.
    }
}
