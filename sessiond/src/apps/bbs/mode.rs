// SPDX-License-Identifier: MIT

//! BBS session mode.
//!
//! Design: [session-modes](/docs/design/session-modes.md),
//! [session-daemon](/docs/design/session-daemon.md)
//!
//! The BBS's [`TextUi`] under a [`LineMode`] is the mode for BBS
//! sessions.
//!
//! The adapter and its [`factory`] live with the BBS application;
//! the session machinery reaches them only through the
//! [`AppModes`](crate::apps::session::mode::AppModes) registry.

use crate::apps::StoreHandles;
use crate::apps::session::mode::line::LineMode;
use crate::apps::session::mode::{AppModeFactory, AppModeFuture, Mode};
use crate::core::services::forward::ForwardHandle;
use crate::mail::BbsConfig;

use super::{Bbs, Caller, TextUi};

// ── Factory ─────────────────────────────────────────────────────────

/// Build the BBS-mode factory for the
/// [`AppModes`](crate::apps::session::mode::AppModes) registry.
///
/// Registered only when the BBS is configured — the `config` argument
/// is the proof.  Each session gets its own [`Bbs`] controller opened
/// for the authenticated callsign.
pub(crate) fn factory(
    stores: &StoreHandles,
    forward: ForwardHandle,
    config: BbsConfig,
    auth: crate::apps::auth::AuthService,
) -> AppModeFactory {
    let messages = stores.messages.clone();
    let profiles = stores.profiles.clone();
    let wp = stores.wp.clone();
    Box::new(move |state| -> AppModeFuture {
        let id = state.id.clone();
        let authenticated_sysop = state.proven.sysop();
        let auth = auth.clone();
        let messages = messages.clone();
        let profiles = profiles.clone();
        let wp = wp.clone();
        let forward = forward.clone();
        let config = config.clone();
        Box::pin(async move {
            let sysop = authenticated_sysop || auth.is_sysop(id.operator());
            let caller = match forward.offer(&id).await {
                Ok(Some(offer)) => Caller::ForwardingPartner(offer),
                Ok(None) => Caller::User,
                Err(e) => {
                    log::warn!("BBS {id}: asking the forward task whether it is a partner: {e}");
                    Caller::User
                }
            };
            let _ = profiles.record_login(id.operator(), jiff::Timestamp::now());
            let bbs =
                Bbs::new(id.operator().clone(), sysop, messages, profiles, wp, forward, config);
            let identity = auth.identity().clone();
            Some(Box::new(LineMode::new(TextUi::new(bbs, identity, caller))) as Box<dyn Mode>)
        })
    })
}

#[cfg(test)]
mod tests {

    use crate::types::station;

    use super::*;
    use crate::apps::session::mock_io::MockIo;
    use crate::apps::session::mode::Next;
    use crate::apps::session::{Proven, State};
    use crate::mail::fbb::sid;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"))
    }

    fn make_bbs_config() -> BbsConfig {
        BbsConfig {
            operator: None,
            data_dir: std::path::PathBuf::from(":memory:"),
            otp_keyphrase: None,
            filters: crate::types::config::MailFilterConfig::default(),
            session_timeout: std::time::Duration::from_secs(1800),
            sysop: crate::mail::sysop::Address::default(),
        }
    }

    fn make_text_ui() -> TextUi {
        let t = crate::apps::bbs::controller::tests_support::bbs("N7LEM", false, make_bbs_config());
        TextUi::new(t.bbs, t.identity, Caller::User)
    }

    fn make_bbs_mode() -> LineMode<TextUi> {
        LineMode::new(make_text_ui())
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
            &stores.hadr,
        );
        let make = factory(&stores, forward, make_bbs_config(), ts.auth.clone());
        let mut state = test_state();

        let mode = make(&state).await;
        assert!(mode.is_some(), "expected BBS mode from configured factory");

        // The constructed mode runs: /B returns to node.
        let mut mode = mode.unwrap();
        let mut io = MockIo::with_input(vec!["/B"]);
        let result = mode.run(io.tty(), &mut state).await;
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
            &stores.hadr,
        );
        let make = factory(&stores, forward, make_bbs_config(), ts.auth.clone());

        for (caller, prompt) in [("W1AW", "W1AW BBS>\n"), ("KZ2X", "KZ2X BBS> ")] {
            let mut state = State::new(id(caller), Proven::Nothing, id("N7LEM"));
            let mut mode = make(&state).await.expect("a BBS");
            let mut io = MockIo::with_input(vec!["/B"]);
            mode.run(io.tty(), &mut state).await;
            assert_eq!(io.take_output().await[1], prompt, "{caller}");
        }
    }

    // ── First-entry tests ───────────────────────────────────────

    #[tokio::test]
    async fn first_run_sends_welcome_and_prompt() {
        let mut mode = make_bbs_mode();
        // User types /B to return to node immediately.
        let mut io = MockIo::with_input(vec!["/B"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Next::Node));
        let output = io.take_output().await;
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
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Next::Node));

        // Second run (resume): no welcome, straight to command loop.
        let mut io = MockIo::with_input(vec!["/B"]);
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Next::Node));
        let output = io.take_output().await;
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

    #[tokio::test]
    async fn a_message_is_collected_after_the_command_that_began_it() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io =
            MockIo::with_input(vec!["S VK2DOT", "Hello there", "Line 1", "Line 2", "/EX", "/B"]);
        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Next::Node));
        let output = io.take_output().await.join("");
        assert!(output.contains("Subject:\n"), "the subject was never asked for: {output:?}");
        assert!(
            output.contains("Enter message body. /EX to send, /ABORT to cancel.\n"),
            "the body was never asked for: {output:?}"
        );
        assert!(output.contains("saved"), "the message was not stored: {output:?}");
    }

    #[tokio::test]
    async fn collecting_a_body_does_not_prompt() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io =
            MockIo::with_input(vec!["S VK2DOT", "Subject", "Line 1", "Line 2", "/EX", "/B"]);
        mode.run(io.tty(), &mut state).await;
        let prompts = io.take_output().await.iter().filter(|s| *s == "N7LEM BBS> ").count();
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
        mode.run(io.tty(), &mut state).await;
        let output = io.take_output().await.join("");
        assert!(output.contains("Message aborted.\n"), "{output:?}");
        assert!(!output.contains("saved"), "an abandoned message was stored: {output:?}");
    }

    #[tokio::test]
    async fn an_empty_subject_is_asked_for_again() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io = MockIo::with_input(vec!["S VK2DOT", "", "Real subject", "Body", "/EX", "/B"]);
        mode.run(io.tty(), &mut state).await;
        let output = io.take_output().await.join("");
        assert!(output.contains("Subject cannot be empty\n"), "{output:?}");
        assert!(output.contains("saved"), "the message was not stored: {output:?}");
    }

    // ── Mode transition tests ───────────────────────────────────

    #[tokio::test]
    async fn return_to_node_on_slash_b() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::with_input(vec!["/B"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Next::Node));
    }

    #[tokio::test]
    async fn disconnect_on_bye() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::with_input(vec!["BYE"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn disconnect_on_quit() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::with_input(vec!["QUIT"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_that_says_nothing_after_our_sid_is_let_go_when_the_offer_closes() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::stalling();
        let mut state = test_state();
        let t0 = tokio::time::Instant::now();

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, None);
        assert_eq!(t0.elapsed(), std::time::Duration::from_secs(120));
    }

    #[tokio::test]
    async fn sid_triggers_fbb_relay() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::with_input(vec!["[FBB-7.00-FHB$]"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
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

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Next::Node));

        let output = io.take_output().await;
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

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, None);
    }

    // ── Suspend test ────────────────────────────────────────────

    #[tokio::test]
    async fn suspend_is_no_op() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::new();

        // suspend should not panic or modify IO.
        mode.suspend(io.tty());
    }

    // ── State preservation across resume ────────────────────────

    #[tokio::test]
    async fn state_preserved_across_resume() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();

        // First run: list messages (sets last_listed), then /B.
        let mut io = MockIo::with_input(vec!["LM", "/B"]);
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Next::Node));

        // Second run (resume): list again — should not crash and
        // should reflect the same BBS session state.
        let mut io = MockIo::with_input(vec!["LM", "/B"]);
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Next::Node));
    }
}
