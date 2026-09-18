// SPDX-License-Identifier: MIT

//! BBS session mode.
//!
//! Design: [session-modes](/docs/design/session-modes.md),
//! [session-daemon](/docs/design/session-daemon.md)
//!
//! [`BbsMode`] wraps a [`TextUi`] and implements [`Mode`] for BBS
//! sessions.  The first `run` sends a welcome, which holds our SID;
//! the line answering it may be a forwarding partner's SID, which
//! sends the session to FBB relay instead.  Everything after that is
//! a command.
//!
//! One loop prompts and reads: what to prompt with the UI says, and
//! a command that wants more than the line it was given leaves a
//! [`Collect`] behind, whose collection runs here as a loop of its
//! own.  So a caller returning from the node is prompted the same as
//! one that never left, and a caller typing a message body is not
//! prompted at all (usrv-3t1).
//!
//! The adapter and its [`factory`] live with the BBS application;
//! the session machinery reaches them only through the
//! [`AppModes`](crate::apps::session::mode::AppModes) registry.

use std::future::Future;
use std::pin::Pin;

use crate::apps::StoreHandles;
use crate::apps::session::mode::{AppModeFactory, AppModeFuture, Mode, Next};
use crate::apps::session::{Io, State};
use crate::core::services::forward::ForwardHandle;
use crate::mail::BbsConfig;
use crate::mail::fbb::sid;

use super::{Bbs, Caller, Collect, Collected, Composition, MAX_BODY_BYTES, TextUi};
use crate::apps::node::Response;

// ── Factory ─────────────────────────────────────────────────────────

/// Build the BBS-mode factory for the
/// [`AppModes`](crate::apps::session::mode::AppModes) registry.
///
/// Registered only when the BBS is configured — the `config` argument
/// is the proof.  Each session gets its own [`Bbs`] controller opened
/// for the authenticated callsign.
pub(crate) fn factory<I: Io>(
    stores: &StoreHandles,
    forward: ForwardHandle,
    config: BbsConfig,
    auth: crate::apps::auth::AuthService,
) -> AppModeFactory<I> {
    let messages = stores.messages.clone();
    let profiles = stores.profiles.clone();
    let wp = stores.wp.clone();
    Box::new(move |state| -> AppModeFuture<I> {
        let call = state.id.to_string();
        let id = state.id.clone();
        let authenticated_sysop = state.sysop;
        let auth = auth.clone();
        let messages = messages.clone();
        let profiles = profiles.clone();
        let wp = wp.clone();
        let forward = forward.clone();
        let config = config.clone();
        Box::pin(async move {
            let sysop = authenticated_sysop || auth.is_sysop(&call).await;
            let caller = match forward.offer(&id).await {
                Ok(Some(offer)) => Caller::ForwardingPartner(offer),
                Ok(None) => Caller::User,
                Err(e) => {
                    log::warn!("BBS {call}: asking the forward task whether it is a partner: {e}");
                    Caller::User
                }
            };
            let bbs = Bbs::new(
                &call,
                sysop,
                auth.identity().clone(),
                messages,
                profiles,
                wp,
                forward,
                config,
            );
            let mode = BbsMode::new(TextUi::new(bbs, caller));
            Some(Box::new(mode) as Box<dyn Mode<I>>)
        })
    })
}

// ── BbsMode ─────────────────────────────────────────────────────────

/// BBS session mode.
///
/// Owns a [`TextUi`] (which owns the [`Bbs`] controller with store
/// handles and config).  Cached by the session across mode
/// transitions — re-entering BBS resumes with all state intact (last
/// listed, last read, compose-in-progress, etc.).
struct BbsMode {
    /// The text UI wrapping the BBS controller.
    ui: TextUi,
    /// How far into the session we are.
    stage: Stage,
}

/// How far a BBS session has got.  Three states, not two flags: the
/// welcome is sent once, the line after it is the only one that can
/// be a forwarding partner's SID, and everything after that is a
/// command (usrv-3t1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Nothing sent yet.
    Greeting,
    /// Welcome sent; the next line answers our SID, or is a command.
    Offered,
    /// Taking commands.
    Serving,
}

impl BbsMode {
    /// Create a new BBS mode wrapping the given text UI.
    fn new(ui: TextUi) -> Self {
        Self { ui, stage: Stage::Greeting }
    }

    /// Read a line with idle timeout from session state.
    ///
    /// Returns `Ok(line)` on success, or a mode transition:
    /// `None` for disconnect/timeout (end session).
    async fn read_line<I: Io>(io: &mut I, state: &mut State) -> Result<String, Option<Next>> {
        let deadline = state.remaining_idle_time();
        match tokio::time::timeout(deadline, io.read_line()).await {
            Ok(Ok(line)) => Ok(String::from_utf8_lossy(&line).into_owned()),
            Ok(Err(_)) => Err(None), // IO error → disconnect
            Err(_elapsed) => {
                let _ = io.send("Timeout\n").await;
                Err(None) // idle timeout → disconnect
            }
        }
    }

    /// Process one line of BBS input through the text UI.
    ///
    /// Sends all responses to the user.  Returns `Some(next)` if
    /// the mode should transition, or `None` to continue the loop.
    async fn say<I: Io>(io: &mut I, responses: Vec<Response>) -> Result<(), Option<Next>> {
        for resp in responses {
            match resp {
                Response::Output(text) => {
                    if io.send(&text).await.is_err() {
                        return Err(None);
                    }
                }
                // The loop prompts before it reads, so the stack's
                // word that a prompt is due (Control::Stay, in
                // node/command.rs) tells this mode nothing it does
                // not already know.  The node's loop still wants it.
                Response::Prompt => {}
                Response::Disconnect => return Err(None),
                Response::Transition(next) => return Err(Some(next)),
            }
        }
        Ok(())
    }

    /// The next line, under the deadline that suits it: a forwarding
    /// partner's SID is waited for as long as our offer stays open,
    /// anything later only as long as the session may sit idle.
    async fn next_line<I: Io>(
        &mut self,
        io: &mut I,
        state: &mut State,
    ) -> Result<String, Option<Next>> {
        let line = if self.stage == Stage::Offered {
            let open_for = self.ui.offer().open_for;
            match tokio::time::timeout(open_for, Self::read_line(io, state)).await {
                Ok(line) => line?,
                Err(_elapsed) => {
                    log::info!("BBS {}: did not answer our SID", state.id);
                    return Err(None);
                }
            }
        } else {
            Self::read_line(io, state).await?
        };
        state.touch();
        Ok(line)
    }

    /// Prompt, read, dispatch, until the session ends or leaves.
    ///
    /// A command that wants more than the line it was given leaves a
    /// [`Collect`] behind, and its collection runs here as its own
    /// loop rather than as states of this one.
    async fn command_loop<I: Io>(&mut self, io: &mut I, state: &mut State) -> Option<Next> {
        loop {
            if io.send(&self.ui.prompt()).await.is_err() {
                return None;
            }
            let line = match self.next_line(io, state).await {
                Ok(l) => l,
                Err(transition) => return transition,
            };

            // Only the line answering our welcome can be a partner's
            // SID, and it settles the session's shape.
            if self.stage == Stage::Offered {
                self.stage = Stage::Serving;
                if let Some(theirs) = sid::parse_sid(line.trim()) {
                    log::info!(
                        "BBS {}: remote sent SID, entering FBB relay: {}",
                        state.id,
                        line.trim()
                    );
                    return Some(Next::FbbRelay { ours: self.ui.offer().sid, theirs });
                }
            }

            let responses = self.ui.process_line(line.trim(), state).await;
            if let Err(transition) = Self::say(io, responses).await {
                return transition;
            }
            if let Some(collect) = self.ui.to_collect() {
                let collected = match collect {
                    Collect::Message(composition) => self.compose(io, state, *composition).await,
                    Collect::Definition(definition) => self.define(io, state, *definition).await,
                };
                if let Err(transition) = collected {
                    return transition;
                }
            }
        }
    }

    /// Collect a message: its subject when the command did not settle
    /// one, then its body, until `/EX`, `/ABORT` or too much.
    async fn compose<I: Io>(
        &mut self,
        io: &mut I,
        state: &mut State,
        composition: Composition,
    ) -> Result<(), Option<Next>> {
        let subject = match &composition.subject {
            Some(subject) => subject.clone(),
            None => loop {
                if io.send("Subject:\n").await.is_err() {
                    return Err(None);
                }
                let line = self.next_line(io, state).await?;
                let subject = line.trim().to_owned();
                if !subject.is_empty() {
                    break subject;
                }
                if io.send("Subject cannot be empty\n").await.is_err() {
                    return Err(None);
                }
            },
        };

        if io.send("Enter message body. /EX to send, /ABORT to cancel.\n").await.is_err() {
            return Err(None);
        }
        let mut lines: Vec<String> = Vec::new();
        let mut total = 0usize;
        loop {
            let line = self.next_line(io, state).await?;
            let trimmed = line.trim();
            let upper = trimmed.to_ascii_uppercase();

            if upper == "/EX" || trimmed == "\x1A" {
                let body = lines.join("\n");
                let said = self.ui.store_message(&composition, &subject, &body).await;
                return Self::say(io, said).await;
            }
            if upper == "/ABORT" {
                return Self::say(io, vec![Response::Output("Message aborted.\n".into())]).await;
            }

            total += line.len() + 1;
            if total > MAX_BODY_BYTES {
                let said = vec![Response::Output("Message too large — aborted.\n".into())];
                return Self::say(io, said).await;
            }
            lines.push(line);
        }
    }

    /// Collect a macro definition, until its `end`.
    async fn define<I: Io>(
        &mut self,
        io: &mut I,
        state: &mut State,
        mut definition: crate::apps::command::macros::Definition,
    ) -> Result<(), Option<Next>> {
        loop {
            let line = self.next_line(io, state).await?;
            match self.ui.defining(&mut definition, line.trim()) {
                Collected::More => {}
                Collected::Said(said) => Self::say(io, said).await?,
                Collected::Done(said) => return Self::say(io, said).await,
            }
        }
    }
}

impl<I: Io> Mode<I> for BbsMode {
    fn run<'a>(
        &'a mut self,
        io: &'a mut I,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(async move {
            if self.stage == Stage::Greeting {
                self.stage = Stage::Offered;
                if io.send(&self.ui.welcome()).await.is_err() {
                    return None;
                }
            }

            self.command_loop(io, state).await
        })
    }

    fn suspend(&mut self, _io: &mut I) {
        // BBS is line-oriented — no unconsumed bytes to push back.
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::store::{message as message_store, profile, wp};
    use crate::types::station;

    use super::*;
    use crate::apps::session::Proven;
    use crate::apps::session::mock_io::MockIo;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), Proven::nothing(), id("N7LEM"))
    }

    fn make_bbs_config() -> BbsConfig {
        BbsConfig {
            data_dir: std::path::PathBuf::from(":memory:"),
            otp_keyphrase: None,
            filter_config: Default::default(),
            session_timeout: std::time::Duration::from_secs(1800),
            sysop: Default::default(),
        }
    }

    fn make_text_ui() -> TextUi {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let forward =
            crate::apps::bbs::controller::tests_support::forward_for(&messages, &profiles, &wp);
        let identity: std::sync::Arc<dyn crate::identity::Identity> = std::sync::Arc::new(
            crate::identity::Local::new(crate::identity::store::Handle::in_memory()).unwrap(),
        );
        let bbs =
            Bbs::new("N7LEM", false, identity, messages, profiles, wp, forward, make_bbs_config());
        TextUi::new(bbs, Caller::User)
    }

    fn make_bbs_mode() -> BbsMode {
        BbsMode::new(make_text_ui())
    }

    // ── Factory test ────────────────────────────────────────────

    #[tokio::test]
    async fn factory_creates_mode_when_configured() {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let stores = ts.store_handles();
        let forward = crate::apps::bbs::controller::tests_support::forward_for(
            &stores.messages,
            &stores.profiles,
            &stores.wp,
        );
        let make = factory::<MockIo>(&stores, forward, make_bbs_config(), ts.auth.clone());
        let mut state = test_state();

        let mode = make(&state).await;
        assert!(mode.is_some(), "expected BBS mode from configured factory");

        // The constructed mode runs: /B returns to node.
        let mut mode = mode.unwrap();
        let mut io = MockIo::with_input(vec!["/B"]);
        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, Some(Next::Node));
    }

    #[tokio::test]
    async fn the_prompt_ends_its_line_for_a_forwarding_partner_and_no_one_else() {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        let stores = ts.store_handles();
        let forward = crate::apps::bbs::controller::tests_support::forward_for(
            &stores.messages,
            &stores.profiles,
            &stores.wp,
        );
        let make = factory::<MockIo>(&stores, forward, make_bbs_config(), ts.auth.clone());

        for (caller, prompt) in [("W1AW", "W1AW BBS>\n"), ("KZ2X", "KZ2X BBS> ")] {
            let mut state = State::new(id(caller), Proven::nothing(), id("N7LEM"));
            let mut mode = make(&state).await.expect("a BBS");
            let mut io = MockIo::with_input(vec!["/B"]);
            mode.run(&mut io, &mut state).await;
            assert_eq!(io.take_output()[1], prompt, "{caller}");
        }
    }

    // ── First-entry tests ───────────────────────────────────────

    #[tokio::test]
    async fn first_run_sends_welcome_and_prompt() {
        let mut mode = make_bbs_mode();
        // User types /B to return to node immediately.
        let mut io = MockIo::with_input(vec!["/B"]);
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        // First output should be the welcome (contains SID).
        assert!(output[0].contains("[noded-"), "expected SID in welcome, got: {}", output[0]);
        assert!(
            output[0].contains("Welcome to the BBS"),
            "expected welcome text, got: {}",
            output[0]
        );
        // Second output should be the prompt.
        assert_eq!(output[1], "N7LEM BBS> ");
    }

    #[tokio::test]
    async fn resume_skips_welcome() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();

        // First run: /B returns to node.
        let mut io = MockIo::with_input(vec!["/B"]);
        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, Some(Next::Node));

        // Second run (resume): no welcome, straight to command loop.
        let mut io = MockIo::with_input(vec!["/B"]);
        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, Some(Next::Node));
        let output = io.take_output();
        // On resume, no welcome — should NOT contain SID.
        for line in &output {
            assert!(!line.contains("[noded-"), "resume should not re-send welcome, got: {line}");
        }
        assert_eq!(
            output.first().map(String::as_str),
            Some("N7LEM BBS> "),
            "a caller coming back from the node is prompted before it reads: {output:?}"
        );
    }

    /// The composition loop: SEND settles the header, then the
    /// collection asks for a subject and reads body lines until /EX.
    #[tokio::test]
    async fn a_message_is_collected_after_the_command_that_began_it() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io =
            MockIo::with_input(vec!["S VK2DOT", "Hello there", "Line 1", "Line 2", "/EX", "/B"]);
        assert_eq!(mode.run(&mut io, &mut state).await, Some(Next::Node));
        let output = io.take_output().join("");
        assert!(output.contains("Subject:\n"), "the subject was never asked for: {output:?}");
        assert!(
            output.contains("Enter message body. /EX to send, /ABORT to cancel.\n"),
            "the body was never asked for: {output:?}"
        );
        assert!(output.contains("saved"), "the message was not stored: {output:?}");
    }

    /// While a body is being collected the caller is not prompted, so
    /// the BBS prompt does not appear in the middle of a message.
    #[tokio::test]
    async fn collecting_a_body_does_not_prompt() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io =
            MockIo::with_input(vec!["S VK2DOT", "Subject", "Line 1", "Line 2", "/EX", "/B"]);
        mode.run(&mut io, &mut state).await;
        let prompts = io.take_output().iter().filter(|s| *s == "N7LEM BBS> ").count();
        assert_eq!(
            prompts, 2,
            "one prompt for SEND and one for the line after the message, and none between"
        );
    }

    #[tokio::test]
    async fn a_collected_message_can_be_abandoned() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io = MockIo::with_input(vec!["S VK2DOT", "Subject", "Some text", "/ABORT", "/B"]);
        mode.run(&mut io, &mut state).await;
        let output = io.take_output().join("");
        assert!(output.contains("Message aborted.\n"), "{output:?}");
        assert!(!output.contains("saved"), "an abandoned message was stored: {output:?}");
    }

    #[tokio::test]
    async fn an_empty_subject_is_asked_for_again() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io = MockIo::with_input(vec!["S VK2DOT", "", "Real subject", "Body", "/EX", "/B"]);
        mode.run(&mut io, &mut state).await;
        let output = io.take_output().join("");
        assert!(output.contains("Subject cannot be empty\n"), "{output:?}");
        assert!(output.contains("saved"), "the message was not stored: {output:?}");
    }

    // ── Mode transition tests ───────────────────────────────────

    #[tokio::test]
    async fn return_to_node_on_slash_b() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::with_input(vec!["/B"]);
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, Some(Next::Node));
    }

    #[tokio::test]
    async fn disconnect_on_bye() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::with_input(vec!["BYE"]);
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn disconnect_on_quit() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::with_input(vec!["QUIT"]);
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_says_nothing_after_our_sid_is_let_go_when_the_offer_closes() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::stalling();
        let mut state = test_state();
        let t0 = tokio::time::Instant::now();

        let result = mode.run(&mut io, &mut state).await;

        assert_eq!(result, None);
        assert_eq!(t0.elapsed(), std::time::Duration::from_secs(120));
    }

    #[tokio::test]
    async fn sid_triggers_fbb_relay() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::with_input(vec!["[FBB-7.00-FHB$]"]);
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(
            result,
            Some(Next::FbbRelay {
                ours: sid::SidFlags::offered_to(None),
                theirs: sid::SidFlags {
                    blocked: true,
                    hierarchical: true,
                    compressed: true,
                    ..Default::default()
                }
            })
        );
    }

    // ── Command processing tests ────────────────────────────────

    #[tokio::test]
    async fn empty_input_re_prompts() {
        let mut mode = make_bbs_mode();
        // Empty line, then /B to exit.
        let mut io = MockIo::with_input(vec!["", "/B"]);
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, Some(Next::Node));

        let output = io.take_output();
        // After welcome + initial prompt, empty line produces another prompt.
        // welcome, prompt, prompt (from empty line), then exit.
        let prompt_count = output.iter().filter(|s| *s == "N7LEM BBS> ").count();
        assert!(prompt_count >= 2, "expected at least 2 prompts, got {prompt_count}");
    }

    #[tokio::test]
    async fn disconnect_on_io_exhaustion() {
        let mut mode = make_bbs_mode();
        // No input at all — read_line returns Disconnected.
        let mut io = MockIo::new();
        let mut state = test_state();

        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, None);
    }

    // ── Suspend test ────────────────────────────────────────────

    #[tokio::test]
    async fn suspend_is_no_op() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::new();

        // suspend should not panic or modify IO.
        mode.suspend(&mut io);
    }

    // ── State preservation across resume ────────────────────────

    #[tokio::test]
    async fn state_preserved_across_resume() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();

        // First run: list messages (sets last_listed), then /B.
        let mut io = MockIo::with_input(vec!["LM", "/B"]);
        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, Some(Next::Node));

        // Second run (resume): list again — should not crash and
        // should reflect the same BBS session state.
        let mut io = MockIo::with_input(vec!["LM", "/B"]);
        let result = mode.run(&mut io, &mut state).await;
        assert_eq!(result, Some(Next::Node));
    }
}
