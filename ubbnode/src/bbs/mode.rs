// SPDX-License-Identifier: ISC

//! BBS session mode.
//!
//! Design: [session-modes](/docs/ubbnode/design/session-modes.md),
//! [session-daemon](/docs/Archive/session-daemon.md)
//!
//! A BBS session is the BBS's [`TextUi`] run in a [`LineMode`].  The
//! session code does not name either one.  It gets the mode from the
//! [`factory`] registered in [`AppModes`](crate::session::mode::AppModes).

use crate::command::line::LineMode;
use crate::session::mode::AppModeFactory;
use crate::session::mode::AppModeFuture;
use crate::session::mode::Kind;
use crate::session::mode::MailHandles;
use crate::session::mode::Mode;
use crate::session::mode::unavailable;

use super::session::Bbs;
use super::{BbsConfig, TextUi};

/// Build the BBS-mode factory for the
/// [`AppModes`](crate::session::mode::AppModes) registry.
///
/// It is registered only when the BBS is configured.  Each session gets its
/// own [`Bbs`], for the operator who is connected.
pub(crate) fn factory(
    mail: MailHandles,
    traffic: messagesd_client::traffic::Handle,
    config: BbsConfig,
) -> AppModeFactory {
    Box::new(move |state| -> AppModeFuture {
        let id = state.id;
        let believed = state.caller().is_believed();
        let bbs = Bbs::new(*id.operator(), mail.clone(), traffic.clone(), config.clone());
        Box::pin(async move {
            let offer = bbs.mail.forward.offer(&id).await.map_err(unavailable(Kind::Bbs))?;
            let partner = offer.filter(|_| believed);
            if let Err(e) = bbs.mail.profiles.record_login(id.operator(), bbs.now()).await {
                log::warn!("BBS {id}: the login is not recorded: {e}");
            }
            Ok(Box::new(LineMode::new(TextUi::new(bbs, partner))) as Box<dyn Mode>)
        })
    })
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::bbs::tests::TestBbs;
    use crate::session::Proven;
    use crate::session::State;
    use crate::session::mock_io::MockIo;
    use crate::session::mode::Leave;
    use crate::session::mode::Next;
    use crate::test_util::{FIVE_MINUTES, config_with_w1aw, spawn_station_with_config, test_state};
    use urf::station::testing::id;
    use urf::transport::Protocol;
    use urf_forward::fbb::sid;
    use userd_client::auth::Role;

    fn make_bbs_mode() -> LineMode<TextUi> {
        LineMode::new(TestBbs::new().ui("N7LEM"))
    }

    #[tokio::test]
    async fn factory_creates_mode_when_configured() {
        let (ts, _cancel) = crate::test_util::spawn_station();
        let make = factory(ts.mail(), ts.messagesd.traffic.clone(), BbsConfig::default());
        let mut state = test_state();

        let mode = make(&state).await;
        assert!(mode.is_ok(), "expected BBS mode from configured factory");

        // Check that the mode runs: /B goes back.
        let mut mode = mode.unwrap();
        let mut io = MockIo::with_input(vec!["/B"]);
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Leave::Back));
    }

    #[tokio::test]
    async fn a_login_is_recorded_at_the_time_of_the_clock_that_the_mail_modes_have() {
        let (ts, _cancel) = crate::test_util::spawn_station();
        let make = factory(ts.mail(), ts.messagesd.traffic.clone(), BbsConfig::default());
        make(&test_state()).await.expect("a BBS");
        let profile = ts.users.profiles.get(id("N7LEM").operator()).await.unwrap().unwrap();
        assert_eq!(profile.last_connected, Some(jiff::Timestamp::constant(1_700_000_000, 0)));
    }

    #[tokio::test]
    async fn the_prompt_ends_its_line_for_a_forwarding_partner_and_no_one_else() {
        let (ts, _cancel) = spawn_station_with_config(config_with_w1aw());
        let make = factory(ts.mail(), ts.messagesd.traffic.clone(), BbsConfig::default());

        for (caller, prompt) in [("W1AW", "W1AW BBS>\n"), ("KZ2X", "KZ2X BBS> ")] {
            let mut state = State::new(
                id(caller),
                Proven::Nothing,
                id("N7LEM"),
                userd::test_util::sessions(),
                FIVE_MINUTES,
            )
            .called_over(Protocol::Ax25);
            let mut mode = make(&state).await.expect("a BBS");
            let mut io = MockIo::with_input(vec!["/B"]);
            mode.run(io.tty(), &mut state).await;
            assert_eq!(io.take_output().await[1], prompt, "{caller}");
        }
    }

    #[tokio::test]
    async fn every_caller_is_turned_away_when_messagesd_does_not_answer() {
        let (ts, _cancel) = spawn_station_with_config(config_with_w1aw());
        let dir = tempfile::tempdir().unwrap();
        let nowhere = urf::dial::Address::Unix(dir.path().join("messagesd.sock"));
        let messagesd = messagesd_client::Client::at(&nowhere);
        let forward = messagesd.forward();
        let mail = MailHandles { messages: messagesd.messages, forward, ..ts.mail() };
        let make = factory(mail, messagesd.traffic, BbsConfig::default());

        let callers =
            [("W1AW", Protocol::Ax25), ("KZ2X", Protocol::Ax25), ("KZ2X", Protocol::Telnet)];
        for (caller, over) in callers {
            let state = State::new(
                id(caller),
                Proven::Nothing,
                id("N7LEM"),
                userd::test_util::sessions(),
                FIVE_MINUTES,
            )
            .called_over(over);
            let told = make(&state).await.err();
            assert_eq!(told.as_deref(), Some("BBS is not available.\n"), "{caller} over {over}");
        }
    }

    async fn welcome_of_kz2x_who_is_sysop_in_a_session_that_has(proven: Proven) -> String {
        let (ts, _cancel) = crate::test_util::spawn_station();
        let kz2x = urf::station::testing::who("KZ2X");
        ts.users.auth.grant(&kz2x, Role::Sysop).await.unwrap();
        let make = factory(ts.mail(), ts.messagesd.traffic.clone(), BbsConfig::default());
        let mut state =
            State::new(id("KZ2X"), proven, id("N7LEM"), userd::test_util::sessions(), FIVE_MINUTES);
        let mut mode = make(&state).await.expect("a BBS");
        let mut io = MockIo::with_input(vec!["/B"]);
        mode.run(io.tty(), &mut state).await;
        io.take_output().await.swap_remove(0)
    }

    #[tokio::test]
    async fn one_who_holds_the_sysop_role_and_has_proved_nothing_is_welcomed_as_a_user() {
        assert_eq!(
            welcome_of_kz2x_who_is_sysop_in_a_session_that_has(Proven::Nothing).await,
            "[ubb-0.1.0-FHB$]\nWelcome to the BBS, KZ2X.\n0 messages, 0 new for you.\n"
        );
    }

    #[tokio::test]
    async fn one_who_has_proved_to_be_the_sysop_is_welcomed_as_the_sysop() {
        assert_eq!(
            welcome_of_kz2x_who_is_sysop_in_a_session_that_has(Proven::Callsign(
                Role::Sysop.into()
            ))
            .await,
            "[ubb-0.1.0-FHB$]\nWelcome to the BBS, KZ2X [Sysop].\n0 messages, 0 new for you.\n"
        );
    }

    #[tokio::test]
    async fn one_who_proves_to_be_the_sysop_after_entering_the_bbs_has_the_sysops_commands_on_return()
     {
        let (ts, _cancel) = crate::test_util::spawn_station();
        let kz2x = urf::station::testing::who("KZ2X");
        ts.users.auth.grant(&kz2x, Role::Sysop).await.unwrap();
        let make = factory(ts.mail(), ts.messagesd.traffic.clone(), BbsConfig::default());
        let mut state = State::new(
            id("KZ2X"),
            Proven::Nothing,
            id("N7LEM"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );
        let mut mode = make(&state).await.expect("a BBS");

        let mut io = MockIo::with_input(vec!["UH ALL", "/B"]);
        mode.run(io.tty(), &mut state).await;
        assert_eq!(
            io.take_output().await,
            [
                "[ubb-0.1.0-FHB$]\nWelcome to the BBS, KZ2X.\n0 messages, 0 new for you.\n",
                "KZ2X BBS> ",
                "*** Unknown command: UH\n",
                "KZ2X BBS> "
            ]
        );

        state.proven = Proven::Callsign(Role::Sysop.into());
        let mut io = MockIo::with_input(vec!["UH ALL", "/B"]);
        mode.run(io.tty(), &mut state).await;
        assert_eq!(io.take_output().await, ["KZ2X BBS> ", "No messages.\n", "KZ2X BBS> "]);
    }

    #[tokio::test]
    async fn first_run_sends_welcome_and_prompt() {
        let mut mode = make_bbs_mode();
        // User types /B to go back immediately.
        let mut io = MockIo::with_input(vec!["/B"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;

        assert_eq!(result, Some(Leave::Back));
        assert_eq!(
            io.take_output().await,
            [
                "[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\n",
                "N7LEM BBS> "
            ]
        );
    }

    #[tokio::test]
    async fn resume_skips_welcome() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();

        // First run: /B goes back.
        let mut io = MockIo::with_input(vec!["/B"]);
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Leave::Back));

        // Second run (resume): no welcome, only the prompt.
        let mut io = MockIo::with_input(vec!["/B"]);
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Leave::Back));
        assert_eq!(
            io.take_output().await,
            ["N7LEM BBS> "],
            "a caller coming back from the node is prompted before it reads, and not welcomed again"
        );
    }

    #[tokio::test]
    async fn a_message_is_collected_after_the_command_that_began_it() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io =
            MockIo::with_input(vec!["S VK2DOT", "Hello there", "Line 1", "Line 2", "/EX", "/B"]);
        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(
            io.take_output().await,
            [
                "[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\n",
                "N7LEM BBS> ",
                "Subject:\n",
                "Enter message body. /EX to send, /ABORT to cancel.\n",
                "Message /N7LEM/SENT/1 saved.\n",
                "N7LEM BBS> "
            ]
        );
    }

    #[tokio::test]
    async fn a_macro_that_begins_two_messages_collects_each_in_turn() {
        let t = TestBbs::new();
        let mut mode = LineMode::new(t.ui("N7LEM"));
        let mut state = test_state();
        let begin = ["DEF N*ET", "S VK2DOT", "SB WX", "END", "NET"];
        let texts = ["Tonight", "At eight", "/EX", "Rain", "All day", "/EX", "R WX/1", "/B"];
        let mut io = MockIo::with_input([&begin[..], &texts[..]].concat());
        assert_eq!(mode.run(io.tty(), &mut state).await, Some(Leave::Back));
        assert_eq!(
            io.take_output().await,
            [
                "[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\n",
                "N7LEM BBS> ",
                "Defining NET; end ends it\n",
                "NET defined\n",
                "N7LEM BBS> ",
                "Subject:\n",
                "Enter message body. /EX to send, /ABORT to cancel.\n",
                "Message /N7LEM/SENT/1 saved.\n",
                "Subject:\n",
                "Enter message body. /EX to send, /ABORT to cancel.\n",
                "Message /N7LEM/SENT/2 saved.\n",
                "N7LEM BBS> ",
                "Message /WX/1 B N\nFrom: N7LEM\nTo: WX\nSubject: Rain\n\nAll day\n",
                "N7LEM BBS> ",
            ]
        );
    }

    #[tokio::test]
    async fn collecting_a_body_does_not_prompt() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io =
            MockIo::with_input(vec!["S VK2DOT", "Subject", "Line 1", "Line 2", "/EX", "/B"]);
        mode.run(io.tty(), &mut state).await;
        assert_eq!(
            io.take_output().await,
            [
                "[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\n",
                "N7LEM BBS> ",
                "Subject:\n",
                "Enter message body. /EX to send, /ABORT to cancel.\n",
                "Message /N7LEM/SENT/1 saved.\n",
                "N7LEM BBS> "
            ],
            "one prompt for SEND and one for the line after the message, and none between"
        );
    }

    #[tokio::test]
    async fn a_collected_message_can_be_abandoned() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io = MockIo::with_input(vec!["S VK2DOT", "Subject", "Some text", "/ABORT", "/B"]);
        mode.run(io.tty(), &mut state).await;
        assert_eq!(
            io.take_output().await,
            [
                "[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\n",
                "N7LEM BBS> ",
                "Subject:\n",
                "Enter message body. /EX to send, /ABORT to cancel.\n",
                "Message aborted.\n",
                "N7LEM BBS> "
            ]
        );
    }

    #[tokio::test]
    async fn an_empty_subject_is_asked_for_again() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();
        let mut io = MockIo::with_input(vec!["S VK2DOT", "", "Real subject", "Body", "/EX", "/B"]);
        mode.run(io.tty(), &mut state).await;
        assert_eq!(
            io.take_output().await,
            [
                "[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\n",
                "N7LEM BBS> ",
                "Subject:\n",
                "Subject cannot be empty\n",
                "Subject:\n",
                "Enter message body. /EX to send, /ABORT to cancel.\n",
                "Message /N7LEM/SENT/1 saved.\n",
                "N7LEM BBS> "
            ]
        );
    }

    #[tokio::test]
    async fn go_back_on_slash_b() {
        let mut mode = make_bbs_mode();
        let mut io = MockIo::with_input(vec!["/B"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Leave::Back));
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
    async fn leaving_the_bbs_says_73_de_and_the_stations_id() {
        let mut mode = LineMode::new(TestBbs::new().ui("KZ2X"));
        let mut io = MockIo::with_input(vec!["B"]);
        let mut state = State::new(
            id("KZ2X"),
            Proven::Nothing,
            id("N7LEM-1"),
            userd::test_util::sessions(),
            FIVE_MINUTES,
        );

        assert_eq!(mode.run(io.tty(), &mut state).await, None);
        assert_eq!(
            io.take_output().await,
            [
                "[ubb-0.1.0-FHB$]\nWelcome to the BBS, KZ2X.\n0 messages, 0 new for you.\n",
                "KZ2X BBS> ",
                "73 de N7LEM-1\n"
            ]
        );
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
            Some(Leave::To(Next::FbbRelay {
                partner: None,
                theirs: sid::SidFlags::BLOCKED
                    | sid::SidFlags::HIERARCHICAL
                    | sid::SidFlags::COMPRESSED
            }))
        );
    }

    #[tokio::test]
    async fn empty_input_re_prompts() {
        let mut mode = make_bbs_mode();
        // Empty line, then /B to exit.
        let mut io = MockIo::with_input(vec!["", "/B"]);
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Leave::Back));

        assert_eq!(
            io.take_output().await,
            [
                "[ubb-0.1.0-FHB$]\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\n",
                "N7LEM BBS> ",
                "N7LEM BBS> "
            ]
        );
    }

    #[tokio::test]
    async fn disconnect_on_io_exhaustion() {
        let mut mode = make_bbs_mode();
        // There is no input at all, so read_line returns Disconnected.
        let mut io = MockIo::new();
        io.hang_up();
        let mut state = test_state();

        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn state_preserved_across_resume() {
        let mut mode = make_bbs_mode();
        let mut state = test_state();

        // First run: list messages, then /B.
        let mut io = MockIo::with_input(vec!["LM", "/B"]);
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Leave::Back));

        // Second run (resume): listing again still works.
        let mut io = MockIo::with_input(vec!["LM", "/B"]);
        let result = mode.run(io.tty(), &mut state).await;
        assert_eq!(result, Some(Leave::Back));
    }
}
