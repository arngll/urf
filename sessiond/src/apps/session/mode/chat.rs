// SPDX-License-Identifier: MIT

//! Chat session mode.
//!
//! Design: [session-modes](/docs/design/session-modes.md)
//!
//! [`ChatMode`] implements [`Mode`] for the interactive chat relay.
//! It bridges between the session's IO adapter and the chat engine
//! via two channels: incoming chat messages arrive on `chat_rx`,
//! and user input is forwarded to `input_tx`.  The mode handles
//! exit commands (`/B`, `/QUIT`) locally; all other input (including
//! slash commands like `/T`, `/U`, `/S`) is forwarded to the engine.

use tokio::sync::mpsc;

use crate::apps::session::State;
use crate::apps::tty::Tty;

use super::{Mode, Next};
use async_trait::async_trait;

/// Chat session mode.
///
/// Constructed with pre-joined state: a channel for incoming chat
/// messages and a channel for forwarding user input.  The chat
/// engine handles slash command processing, message routing, and
/// user lifecycle; this mode is purely the IO relay.
///
/// Cached by the session across mode transitions.  While in another
/// mode (e.g., Node), chat messages buffer in `chat_rx` and are
/// delivered when the user returns to Chat.
pub(crate) struct ChatMode {
    /// Incoming chat messages from the engine.
    chat_rx: mpsc::Receiver<String>,
    /// Sender for forwarding user input to the engine.
    input_tx: mpsc::Sender<String>,
    /// Welcome text (sent on first entry only).
    greeting: Option<String>,
}

impl ChatMode {
    /// Create a new chat mode with pre-joined state.
    ///
    /// - `chat_rx`: channel delivering formatted chat messages from
    ///   the engine.
    /// - `input_tx`: channel for forwarding user-typed lines to the
    ///   engine (slash commands, chat text, etc.).
    /// - `greeting`: text to send on first entry (user list, motd).
    pub(crate) fn new(
        chat_rx: mpsc::Receiver<String>,
        input_tx: mpsc::Sender<String>,
        greeting: Option<String>,
    ) -> Self {
        Self { chat_rx, input_tx, greeting }
    }

    /// The chat relay loop.
    ///
    /// Multiplexes between user input, incoming chat messages, and
    /// idle timeout using `tokio::select!`.
    async fn relay(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        loop {
            let idle_deadline = state.idle_deadline();
            tokio::select! {
                line = tty.read_line() => {
                    match line {
                        Ok(line) => {
                            state.touch();
                            let line = String::from_utf8_lossy(&line);
                            let trimmed = line.trim();

                            // Exit commands are handled locally.
                            if super::is_bye(trimmed) {
                                return Some(Next::Node);
                            }
                            if trimmed.eq_ignore_ascii_case("/QUIT") {
                                return None;
                            }

                            // Everything else goes to the chat engine.
                            if self.input_tx.send(trimmed.to_string()).await.is_err() {
                                return None; // Engine disconnected.
                            }
                        }
                        Err(_) => return None,
                    }
                }

                msg = self.chat_rx.recv() => {
                    match msg {
                        Some(text) => {
                            if tty.send(&text).await.is_err() {
                                return None;
                            }
                        }
                        None => return None, // Engine shut down.
                    }
                }

                () = tokio::time::sleep_until(idle_deadline) => {
                    tty.timed_out().await;
                    state.touch();
                    return Some(Next::Node);
                }
            }
        }
    }
}

#[async_trait]
impl Mode for ChatMode {
    async fn run(&mut self, tty: &mut Tty, state: &mut State) -> Option<Next> {
        if let Some(greeting) = self.greeting.take()
            && tty.send(&greeting).await.is_err()
        {
            return None;
        }

        self.relay(tty, state).await
    }

    fn suspend(&mut self, _tty: &mut Tty) {
        // Chat session stays active while in another mode.
        // Messages buffer in chat_rx until the user returns.
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {

    use crate::types::station;

    use super::*;

    use crate::apps::session::Proven;
    use crate::apps::session::mock_io::MockIo;
    use crate::apps::session::mode::Mode;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"))
    }

    /// Create a ChatMode with connected channels.
    ///
    /// Returns `(mode, chat_tx, input_rx)`:
    /// - `chat_tx`: send chat messages to the mode (simulates engine)
    /// - `input_rx`: receive user input forwarded by the mode
    fn make_chat_mode(welcome: &str) -> (ChatMode, mpsc::Sender<String>, mpsc::Receiver<String>) {
        let (chat_tx, chat_rx) = mpsc::channel(16);
        let (input_tx, input_rx) = mpsc::channel(16);
        let mode =
            ChatMode::new(chat_rx, input_tx, (!welcome.is_empty()).then(|| welcome.to_owned()));
        (mode, chat_tx, input_rx)
    }

    // ── First-entry tests ───────────────────────────────────────

    #[tokio::test]
    async fn an_idle_chat_returns_to_the_node_with_a_fresh_idle_time() {
        let (mut mode, _chat_tx, _input_rx) = make_chat_mode("");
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
    async fn first_run_sends_welcome() {
        let (mut mode, _chat_tx, _input_rx) = make_chat_mode("Welcome to chat!\n");
        let mut io = MockIo::with_input(vec!["/B"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output().await;
        assert_eq!(output[0], "Welcome to chat!\n");
    }

    #[tokio::test]
    async fn resume_skips_welcome() {
        let (mut mode, _chat_tx, _input_rx) = make_chat_mode("Welcome!\n");
        let mut state = test_state();

        // First run.
        let mut io = MockIo::with_input(vec!["/B"]);
        mode.run(io.tty(), &mut state).await;

        // Second run (resume).
        let mut io = MockIo::with_input(vec!["/B"]);
        mode.run(io.tty(), &mut state).await;
        let output = io.take_output().await;
        for line in &output {
            assert_ne!(line, "Welcome!\n", "resume should not re-send welcome");
        }
    }

    // ── Exit command tests ──────────────────────────────────────

    #[tokio::test]
    async fn slash_b_returns_to_node() {
        let (mut mode, _chat_tx, _input_rx) = make_chat_mode("");
        let mut io = MockIo::with_input(vec!["/B"]);
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
    }

    #[tokio::test]
    async fn slash_bye_returns_to_node() {
        let (mut mode, _chat_tx, _input_rx) = make_chat_mode("");
        let mut io = MockIo::with_input(vec!["/bye"]);
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
    }

    #[tokio::test]
    async fn slash_quit_disconnects() {
        let (mut mode, _chat_tx, _input_rx) = make_chat_mode("");
        let mut io = MockIo::with_input(vec!["/QUIT"]);
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
    }

    // ── Input forwarding tests ──────────────────────────────────

    #[tokio::test]
    async fn user_input_forwarded_to_engine() {
        let (mut mode, _chat_tx, mut input_rx) = make_chat_mode("");
        let mut io = MockIo::with_input(vec!["Hello world", "/B"]);
        let mut state = test_state();

        mode.run(io.tty(), &mut state).await;

        let forwarded = input_rx.try_recv().unwrap();
        assert_eq!(forwarded, "Hello world");
    }

    #[tokio::test]
    async fn slash_commands_forwarded_to_engine() {
        let (mut mode, _chat_tx, mut input_rx) = make_chat_mode("");
        // /T is a chat command, should be forwarded (not handled locally).
        let mut io = MockIo::with_input(vec!["/T General", "/B"]);
        let mut state = test_state();

        mode.run(io.tty(), &mut state).await;

        let forwarded = input_rx.try_recv().unwrap();
        assert_eq!(forwarded, "/T General");
    }

    // ── Message delivery tests ──────────────────────────────────
    //
    // These use ChannelIo so that read_line pends until input is
    // available, making tokio::select! deterministic: the chat_rx
    // branch fires first because it has a buffered message, while
    // read_line is still waiting.

    #[tokio::test]
    async fn chat_message_delivered_to_user() {
        let (chat_tx, chat_rx) = mpsc::channel(16);
        let (input_tx, _input_rx) = mpsc::channel(16);
        let mut io = MockIo::new();
        let user = io.feed();

        let mut mode = ChatMode::new(chat_rx, input_tx, None);

        let mut state = test_state();

        // Buffer a chat message before starting the relay.
        chat_tx.send("VK2DOT: Hello!\n".into()).await.unwrap();

        // After the message is delivered, send /B to exit cleanly.
        let chat_tx_clone = chat_tx.clone();
        tokio::spawn(async move {
            // Give the relay loop time to deliver the message.
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            drop(chat_tx_clone);
            user.send(bytes::Bytes::from("/B\r")).await.unwrap();
        });

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output().await;
        assert_eq!(output, vec!["VK2DOT: Hello!\n"]);
    }

    #[tokio::test]
    async fn multiple_chat_messages_delivered() {
        let (chat_tx, chat_rx) = mpsc::channel(16);
        let (input_tx, _input_rx) = mpsc::channel(16);
        let mut io = MockIo::new();
        let user = io.feed();

        let mut mode = ChatMode::new(chat_rx, input_tx, None);

        let mut state = test_state();

        // Buffer two messages.
        chat_tx.send("VK2DOT: First\n".into()).await.unwrap();
        chat_tx.send("N7LEM: Second\n".into()).await.unwrap();

        // Keep chat_tx alive so the engine doesn't appear to shut
        // down.  Send /B after a delay to exit cleanly.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            user.send(bytes::Bytes::from("/B\r")).await.unwrap();
            // Keep chat_tx alive until after /B is processed —
            // dropping it immediately makes chat_rx return None,
            // racing with the /B in tokio::select!.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(chat_tx);
        });

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output().await;
        assert_eq!(output, vec!["VK2DOT: First\n", "N7LEM: Second\n"]);
    }

    // ── Disconnect tests ────────────────────────────────────────

    #[tokio::test]
    async fn disconnect_on_io_exhaustion() {
        let (mut mode, _chat_tx, _input_rx) = make_chat_mode("");
        let mut io = MockIo::with_input(vec![]); // The caller hung up.
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
    }

    #[tokio::test]
    async fn disconnect_on_engine_shutdown() {
        let (mut mode, chat_tx, _input_rx) = make_chat_mode("");
        drop(chat_tx); // Engine gone.
        let mut io = MockIo::new();
        let mut state = test_state();

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
    }

    // ── Suspend test ────────────────────────────────────────────

    #[tokio::test]
    async fn suspend_is_no_op() {
        let (mut mode, _chat_tx, _input_rx) = make_chat_mode("");
        let mut io = MockIo::new();

        mode.suspend(io.tty());
        // No panic, no side effects.
    }
}
