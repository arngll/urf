// SPDX-License-Identifier: ISC

use super::*;
use crate::command::eval::Commands;
use crate::command::eval::Control;
use crate::command::eval::Evaluated;
use crate::definitions::Diagnostic;
use crate::definitions::Invocation;
use crate::definitions::Value;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::session::mode::Next;
use crate::test_util::test_state;
use async_trait::async_trait;
use std::time::Duration;
use tokio::time::Instant;
use urf::station::testing::{id, who};
use urf::telemetry::testing::{keep_warnings, warnings_about};
use userd::identity::totp::Secret;
use userd::test_util::Served;
use userd_client::auth::{AuthService, Role, Roles};

use urf::rose;
use urf::transport::Called;

fn make_ui() -> TextUi {
    make_ui_with_auth().0
}

fn make_ui_with_auth() -> (TextUi, AuthService) {
    let auth = userd::test_util::served().client.auth;
    (make_ui_asking(auth.clone()), auth)
}

fn make_ui_asking(auth: AuthService) -> TextUi {
    let (shared, _cancel) = crate::test_util::spawn_station();
    let mheard = shared.mheard.clone();
    let (monitor_tx, _) = tokio::sync::broadcast::channel(16);
    let packet = shared.packet.clone();

    use super::super::node_commands::{NodeCommands, NodeHandles};
    use super::super::service_commands::{CmsCommands, WpCommands, WpHandles};
    use super::super::station_commands::{StationCommands, StationHandles};
    use crate::command::definitions_parser::DefinitionsParser;
    use crate::command::stack::CommandStack;
    use crate::definitions::Binding;
    let node = DefinitionsParser::<NodeCommands>::new(
        Binding::compiled_in(super::super::node_commands::DEFINITIONS),
        NodeHandles {
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            packet: shared.packet.clone(),
            my_id: shared.my_id,
            my_alias: shared.my_alias,
            config: std::sync::Arc::clone(&shared.config),
            sessions: shared.sessions.clone(),
            mheard: mheard.clone(),
            station_started: None,
        },
    );
    let station = DefinitionsParser::<StationCommands>::new(
        Binding::compiled_in(super::super::station_commands::DEFINITIONS),
        StationHandles {
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            timezone: jiff::tz::TimeZone::UTC,
            packet: shared.packet.clone(),
            config: std::sync::Arc::clone(&shared.config),
            mheard: mheard.clone(),
        },
    );
    let wp = DefinitionsParser::<WpCommands>::new(
        Binding::compiled_in(super::super::service_commands::WP),
        WpHandles { wp: shared.users.wp.clone() },
    );
    let cms = DefinitionsParser::<CmsCommands>::new(
        Binding::compiled_in(super::super::service_commands::CMS),
        (),
    );
    let parsers: Vec<Box<dyn crate::command::stack::CommandParser>> =
        vec![Box::new(station), Box::new(wp), Box::new(cms), Box::new(node)];
    let stack = CommandStack::new(parsers);

    TextUi::new(
        auth,
        super::super::sysop_commands::SysopHandles {
            aprs: None,
            config: std::sync::Arc::clone(&shared.config),
            sessions: shared.sessions.clone(),
            hadr: shared.messagesd.hadr.clone(),
            forward: shared.messagesd.forward(),
        },
        stack,
        None,
        monitor_tx,
        packet,
    )
}

const NODE_HELP: &str = concat!(
    "Session:\n",
    "  B[YE]       Disconnect from node\n",
    "  C[ONNECT]   Connect to a station or X.121 address\n",
    "  EX[IT]      Disconnect from node\n",
    "  IDLE[TIME]  Set idle timeout in seconds, 0 (the station's) or NONE (sysop)\n",
    "  LIS[TEN]    Set listen ports\n",
    "  PAC[LEN]    Set largest frame of new calls; a call already up keeps its size\n",
    "  PASS[WORD]  Authenticate as sysop\n",
    "  Q[UIT]      Disconnect from node\n",
    "Info:\n",
    "  ?           List the command names\n",
    "  DATE        Current date and time\n",
    "  DUMP        Diagnostic dump\n",
    "  H[ELP]      Display available commands\n",
    "  I[NFO]      Node information\n",
    "  LINKED      Gateway sessions\n",
    "  S[TATS]     Sessions and packetd\n",
    "  U[SERS]     Active sessions\n",
    "  V[ERSION]   Software version\n",
    "Networks:\n",
    "  L[INKS]     Live links and circuits\n",
    "  N[ODES]     Nodes of each network\n",
    "  R[OUTES]    Routes of each network\n",
    "Ports:\n",
    "  MHL         Heard stations (local time)\n",
    "  MHLV        Heard stations (verbose, local time)\n",
    "  MHU         Heard stations (UTC)\n",
    "  MHUV        Heard stations (verbose, UTC)\n",
    "  MHV         Heard stations (verbose, local time)\n",
    "  M[HEARD]    Heard stations list\n",
    "  P[ORTS]     Configured ports\n",
    "Services:\n",
    "  CMS         CMS server status\n",
    "  FLMSG       FLMSG integration status\n",
    "  WP          White Pages lookup\n",
    "Abbreviations:\n",
    "  CAL         date\n",
    "  TIME        date\n",
    "  WHO         users\n",
);

#[tokio::test]
async fn empty_input_gives_prompt() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("", &mut state).await;
    assert_eq!(responses, Vec::new());
}

#[tokio::test]
async fn whitespace_input_gives_prompt() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("   ", &mut state).await;
    assert_eq!(responses, Vec::new());
}

#[tokio::test]
async fn bye_disconnects() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("BYE", &mut state).await;
    assert_eq!(responses, vec![Response::Disconnect]);
}

#[tokio::test]
async fn quit_disconnects() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("QUIT", &mut state).await;
    assert_eq!(responses, vec![Response::Disconnect]);
}

#[tokio::test]
async fn help_returns_categorized_output() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("HELP", &mut state).await;
    assert_eq!(responses, vec![Response::Output(NODE_HELP.into())]);
}

#[tokio::test]
async fn the_ui_defines_help_its_question_mark_and_password() {
    assert_eq!(
        crate::definitions::Definitions::parse(OWN).unwrap().aligned_with(UiCommands::signatures()),
        Ok(())
    );
    let own = crate::definitions::Definitions::parse(OWN).unwrap();
    let names: Vec<&str> = own.commands().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["HELP", "?", "PASSWORD"]);
    let mut ui = make_ui();
    let mut state = test_state();
    let help = ui.process_line("HELP", &mut state).await;
    assert_eq!(ui.process_line("h", &mut state).await, help);
    assert_eq!(help, vec![Response::Output(NODE_HELP.into())]);
    assert_eq!(
        ui.process_line("help me", &mut state).await,
        vec![Response::Output("*** Unknown command: me\n".into())]
    );
}
#[tokio::test]
async fn help_or_a_question_mark_with_a_command_says_its_usage_and_help() {
    let mut ui = make_ui();
    let mut state = test_state();
    let mheard = vec![Response::Output("M[HEARD] [port]\n  Heard stations list\n".into())];
    assert_eq!(ui.process_line("HELP MHEARD", &mut state).await, mheard);
    assert_eq!(ui.process_line("? mh", &mut state).await, mheard);
    assert_eq!(
        ui.process_line("HELP WHO", &mut state).await,
        vec![Response::Output("WHO stands for users\n".into())]
    );
    assert_eq!(
        ui.process_line("HELP XYZZY", &mut state).await,
        vec![Response::Output("*** Unknown command: XYZZY\n".into())]
    );
}

#[tokio::test]
async fn a_question_mark_lists_the_command_names_as_linbpq_does() {
    let mut ui = make_ui();
    let mut state = test_state();
    assert_eq!(
        ui.process_line("?", &mut state).await,
        vec![Response::Output(
            concat!(
                "BYE CMS CONNECT DATE DUMP EXIT FLMSG HELP IDLETIME INFO LINKED LINKS LISTEN\n",
                "MHEARD MHL MHLV MHU MHUV MHV NODES PACLEN PASSWORD PORTS QUIT ROUTES STATS\n",
                "USERS VERSION WP\n",
            )
            .into()
        )]
    );
}

#[tokio::test]
async fn version_returns_output_and_prompt() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("VERSION", &mut state).await;
    assert_eq!(
        responses,
        vec![Response::Output(format!("ubbnode {}\n", env!("CARGO_PKG_VERSION")).into())]
    );
}

#[tokio::test]
async fn unknown_command_shows_error() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("XYZZY", &mut state).await;
    assert_eq!(responses, vec![Response::Output("*** Unknown command: XYZZY\n".into())]);
}

#[tokio::test]
async fn chat_unknown_when_not_configured() {
    // Chat is not configured, so its definitions are not on the stack.
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("CHAT", &mut state).await;
    assert_eq!(responses, vec![Response::Output("*** Unknown command: CHAT\n".into())]);
}

#[tokio::test]
async fn bbs_unknown_when_not_configured() {
    // The BBS is not configured, so its definitions are not on the stack.
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("BBS", &mut state).await;
    assert_eq!(responses, vec![Response::Output("*** Unknown command: BBS\n".into())]);
}

#[tokio::test]
async fn connect_returns_transition() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("C N0CALL", &mut state).await;
    assert_eq!(
        responses,
        vec![
            Response::Output("Connecting to N0CALL...\n".into()),
            Response::Transition(Next::Call(Called::Netrom { dst: id("N0CALL") })),
        ]
    );
}

/// The line a station with the caller's password would send in answer to
/// `challenge`.
fn prove(challenge: &str, call: &str, password: &str) -> String {
    use userd_client::srp;
    let mut words = challenge.split_whitespace();
    assert_eq!(words.next(), Some("SRP"), "the challenge names SRP: {challenge:?}");
    let salt = hex::decode(words.next().expect("a salt")).expect("hex");
    let b_pub = hex::decode(words.next().expect("a public ephemeral")).expect("hex");
    let client = srp::ClientSession::new(&mut rand::rng(), &who(call), password.as_bytes());
    let a_pub = hex::encode(client.public_ephemeral());
    let (m1, _) = client.process_challenge(&salt, &b_pub).unwrap();
    format!("{a_pub} {}", hex::encode(m1))
}

fn said(responses: &[Response]) -> String {
    responses
        .iter()
        .filter_map(|r| match r {
            Response::Output(text) => Some(String::from_utf8(text.to_vec()).unwrap()),
            _ => None,
        })
        .collect()
}

async fn answered(ui: &mut TextUi, line: &str, state: &mut State) -> Vec<Response> {
    let Some(asked) = ui.to_collect() else { panic!("PASSWORD left no challenge to answer") };
    ui.proving(line.into(), state, &asked).await
}

#[tokio::test]
async fn a_station_with_no_credential_is_told_there_is_nothing_to_prove() {
    let (mut ui, _auth) = make_ui_with_auth();
    let mut state = test_state();

    let responses = ui.process_line("PASSWORD", &mut state).await;

    assert_eq!(said(&responses), "N7LEM has nothing to prove with\n");
    assert!(!state.proven.sysop());
}

const UNCHECKED: &str = "The station cannot check who you are right now. Call again later.\n";

#[tokio::test(start_paused = true)]
async fn a_caller_is_told_they_cannot_be_checked_when_no_challenge_comes_within_five_seconds() {
    keep_warnings();
    let (users, _asked) = userd::test_util::client_withholding(&["Describe"]);
    let mut ui = make_ui_asking(users.auth);
    let mut state = test_state();
    state.id = id("G4KLX-7");
    let typed = Instant::now();
    let responses = ui.process_line("PASSWORD", &mut state).await;
    assert_eq!(said(&responses), UNCHECKED);
    assert_eq!(typed.elapsed(), Duration::from_secs(5));
    assert!(ui.to_collect().is_none());
    assert_eq!(
        warnings_about("G4KLX-7"),
        ["G4KLX-7 cannot be checked: userd did not answer within 5s"]
    );
}

#[tokio::test]
async fn a_caller_is_told_they_cannot_be_checked_when_the_proof_is_not_within_five_seconds() {
    keep_warnings();
    let (users, _asked) = userd::test_util::client_withholding(&["Prove"]);
    users.auth.set_password(&who("VK2DOT"), "hunter2").await.unwrap();
    let mut ui = make_ui_asking(users.auth);
    let mut state = test_state();
    state.id = id("VK2DOT-3");
    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "VK2DOT", "hunter2");
    tokio::time::pause();
    let typed = Instant::now();
    let responses = answered(&mut ui, &answer, &mut state).await;
    assert_eq!(said(&responses), UNCHECKED);
    assert_eq!(typed.elapsed().as_secs(), 5);
    assert_eq!(state.proven, crate::session::Proven::Nothing);
    assert_eq!(
        warnings_about("VK2DOT-3"),
        ["VK2DOT-3 cannot be checked: userd did not answer within 5s"]
    );
}

#[tokio::test]
async fn a_proven_station_holding_the_role_becomes_sysop() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    auth.grant(&who("N7LEM"), Role::Sysop).await.unwrap();
    let mut state = test_state();

    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter2");
    let said = said(&answered(&mut ui, &answer, &mut state).await);

    assert!(said.starts_with("SRP OK "), "{said:?}");
    assert!(state.proven.sysop(), "the role is held, so proving it makes a sysop");
}

#[tokio::test]
async fn a_proven_traffic_handler_is_one_in_the_session_and_is_no_sysop() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    auth.grant(&who("N7LEM"), Role::TrafficHandler).await.unwrap();
    let mut state = test_state();

    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter2");
    answered(&mut ui, &answer, &mut state).await;

    assert_eq!(state.proven, crate::session::Proven::Callsign(Role::TrafficHandler.into()));
    assert!(!state.proven.sysop());
}

#[tokio::test]
async fn a_proven_station_without_the_role_is_no_sysop() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();

    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter2");
    let said = said(&answered(&mut ui, &answer, &mut state).await);

    assert!(said.starts_with("SRP OK "), "{said:?}");
    assert!(!state.proven.sysop(), "proving who you are grants nothing on its own");
}

#[tokio::test]
async fn a_wrong_password_proves_nothing() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    auth.grant(&who("N7LEM"), Role::Sysop).await.unwrap();
    let mut state = test_state();

    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter3");
    let responses = answered(&mut ui, &answer, &mut state).await;

    assert_eq!(said(&responses), "SRP FAIL\n");
    assert!(!state.proven.sysop());
}

#[tokio::test]
async fn a_line_that_is_no_proof_at_all_proves_nothing() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();

    ui.process_line("PASSWORD", &mut state).await;
    let responses = answered(&mut ui, "hunter2", &mut state).await;

    assert_eq!(said(&responses), "SRP FAIL\n");
    assert!(!state.proven.sysop());
}

async fn fails_after(
    ui: &mut TextUi,
    state: &mut State,
    wrong: &str,
    seconds: u64,
) -> Vec<Response> {
    let typed = Instant::now();
    ui.process_line("PASSWORD", state).await;
    let responses = answered(ui, wrong, state).await;
    assert_eq!(typed.elapsed(), Duration::from_secs(seconds));
    responses
}

#[tokio::test(start_paused = true)]
async fn the_fourth_wrong_proof_is_answered_after_five_seconds() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();
    for seconds in [0, 0, 0, 5] {
        let responses = fails_after(&mut ui, &mut state, "00 00", seconds).await;
        assert_eq!(responses, [Response::Output("SRP FAIL\n".into())]);
    }
}

#[tokio::test(start_paused = true)]
async fn the_tenth_wrong_proof_is_answered_and_ends_the_session() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();
    for seconds in [0, 0, 0, 5, 10, 15, 20, 25, 30] {
        let responses = fails_after(&mut ui, &mut state, "00 00", seconds).await;
        assert_eq!(responses, [Response::Output("SRP FAIL\n".into())]);
    }
    assert_eq!(
        fails_after(&mut ui, &mut state, "00 00", 0).await,
        [Response::Output("SRP FAIL\n".into()), Response::Disconnect]
    );
}

#[tokio::test(start_paused = true)]
async fn the_tenth_wrong_code_is_answered_and_ends_the_session() {
    let users = userd::test_util::served();
    has_secret(&users, "N7LEM");
    let mut ui = make_ui_asking(users.client.auth);
    let mut state = test_state();
    for seconds in [0, 0, 0, 5, 10, 15, 20, 25, 30] {
        let responses = fails_after(&mut ui, &mut state, "136087", seconds).await;
        assert_eq!(responses, [Response::Output("TOTP FAIL\n".into())]);
    }
    assert_eq!(
        fails_after(&mut ui, &mut state, "hunter2", 0).await,
        [Response::Output("TOTP FAIL\n".into()), Response::Disconnect]
    );
}

#[tokio::test(start_paused = true)]
async fn a_right_proof_starts_the_count_of_wrong_ones_again() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();
    for _ in 0..3 {
        fails_after(&mut ui, &mut state, "00 00", 0).await;
    }
    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter2");
    assert!(said(&answered(&mut ui, &answer, &mut state).await).starts_with("SRP OK "));
    fails_after(&mut ui, &mut state, "00 00", 0).await;
}

fn has_secret(users: &Served, call: &str) {
    let secret = Secret::from(*b"12345678901234567890");
    users.stores.identity.set_totp(&who(call), &secret).unwrap();
}

async fn told(ui: &mut TextUi, line: &str, state: &mut State) -> String {
    said(&ui.process_line(line, state).await)
}

#[tokio::test]
async fn a_sysop_with_a_secret_is_asked_for_a_code_and_gets_the_commands_a_password_gets() {
    let users = userd::test_util::served();
    let auth = users.client.auth.clone();
    auth.grant(&who("N7LEM"), Role::Sysop).await.unwrap();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();

    let mut by_password = make_ui_asking(auth.clone());
    let mut state = test_state();
    let before = told(&mut by_password, "?", &mut state).await;
    let challenge = told(&mut by_password, "PASSWORD", &mut state).await;
    let answer = prove(&challenge, "N7LEM", "hunter2");
    answered(&mut by_password, &answer, &mut state).await;
    let sysops = told(&mut by_password, "?", &mut state).await;
    assert_ne!(sysops, before);

    has_secret(&users, "N7LEM");
    let mut by_code = make_ui_asking(auth);
    let mut state = test_state();
    assert_eq!(told(&mut by_code, "PASSWORD", &mut state).await, "TOTP\n");
    assert_eq!(
        answered(&mut by_code, "921300", &mut state).await,
        [Response::Output("TOTP OK\n".into()), Response::Output("Ok\n".into())]
    );
    assert_eq!(state.proven, crate::session::Proven::Callsign(Role::Sysop.into()));
    assert_eq!(told(&mut by_code, "?", &mut state).await, sysops);
}

#[tokio::test]
async fn a_code_proves_the_callsign_of_a_user_who_is_not_sysop_and_grants_nothing() {
    let users = userd::test_util::served();
    has_secret(&users, "N7LEM");
    let mut ui = make_ui_asking(users.client.auth);
    let mut state = test_state();
    assert_eq!(told(&mut ui, "PASSWORD", &mut state).await, "TOTP\n");
    let responses = answered(&mut ui, "921300", &mut state).await;
    assert_eq!(responses, [Response::Output("TOTP OK\n".into())]);
    assert_eq!(state.proven, crate::session::Proven::Callsign(Roles::default()));
}

#[tokio::test]
async fn a_code_that_was_used_proves_nothing_in_another_session() {
    let users = userd::test_util::served();
    has_secret(&users, "N7LEM");
    let auth = users.client.auth;
    let mut first = make_ui_asking(auth.clone());
    let mut state = test_state();
    first.process_line("PASSWORD", &mut state).await;
    assert_eq!(said(&answered(&mut first, "921300", &mut state).await), "TOTP OK\n");

    let mut second = make_ui_asking(auth);
    let mut state = test_state();
    second.process_line("PASSWORD", &mut state).await;
    assert_eq!(said(&answered(&mut second, "921300", &mut state).await), "TOTP FAIL\n");
    assert_eq!(state.proven, crate::session::Proven::Nothing);
}

#[tokio::test]
async fn a_right_code_straight_after_a_wrong_one_gets_the_answer_a_wrong_one_gets() {
    let users = userd::test_util::served();
    has_secret(&users, "N7LEM");
    let mut ui = make_ui_asking(users.client.auth);
    let mut state = test_state();
    ui.process_line("PASSWORD", &mut state).await;
    assert_eq!(said(&answered(&mut ui, "136087", &mut state).await), "TOTP FAIL\n");
    assert_eq!(told(&mut ui, "PASSWORD", &mut state).await, "TOTP\n");
    assert_eq!(said(&answered(&mut ui, "921300", &mut state).await), "TOTP FAIL\n");
    assert_eq!(state.proven, crate::session::Proven::Nothing);
}

#[tokio::test]
async fn a_line_that_is_not_the_code_proves_nothing() {
    let users = userd::test_util::served();
    has_secret(&users, "N7LEM");
    let mut ui = make_ui_asking(users.client.auth);
    let mut state = test_state();
    ui.process_line("PASSWORD", &mut state).await;
    assert_eq!(said(&answered(&mut ui, "136087", &mut state).await), "TOTP FAIL\n");
    ui.process_line("PASSWORD", &mut state).await;
    assert_eq!(said(&answered(&mut ui, "hunter2", &mut state).await), "TOTP FAIL\n");
    assert_eq!(state.proven, crate::session::Proven::Nothing);
    assert!(ui.to_collect().is_none());
}

#[tokio::test]
async fn a_caller_is_told_they_cannot_be_checked_when_the_code_is_not_within_five_seconds() {
    keep_warnings();
    let users = userd::test_util::served_withholding(&["CheckCode"]);
    has_secret(&users, "VK2DOT");
    let mut ui = make_ui_asking(users.client.auth);
    let mut state = test_state();
    state.id = id("VK2DOT-4");
    assert_eq!(told(&mut ui, "PASSWORD", &mut state).await, "TOTP\n");
    tokio::time::pause();
    let typed = Instant::now();
    let responses = answered(&mut ui, "921300", &mut state).await;
    assert_eq!(said(&responses), UNCHECKED);
    assert_eq!(typed.elapsed().as_secs(), 5);
    assert_eq!(state.proven, crate::session::Proven::Nothing);
    assert_eq!(
        warnings_about("VK2DOT-4"),
        ["VK2DOT-4 cannot be checked: userd did not answer within 5s"]
    );
}

#[tokio::test]
async fn ports_returns_output() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("PORTS", &mut state).await;
    assert_eq!(
        responses,
        vec![Response::Output(
            concat!("Ports:\n", "  1 vhf0\n", "  2 vhf1\n", "  3 udp0\n",).into()
        )]
    );
}

#[tokio::test]
async fn paclen_show() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("PACLEN", &mut state).await;
    assert_eq!(
        responses,
        vec![Response::Output(
            "Paclen: default (largest frame of calls placed from now on)\n".into()
        )]
    );
}

#[tokio::test]
async fn paclen_set() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("PACLEN 128", &mut state).await;
    assert_eq!(
        responses,
        vec![Response::Output("Paclen: 128 (largest frame of calls placed from now on)\n".into())]
    );
    assert_eq!(state.paclen, std::num::NonZeroU16::new(128));
}

#[tokio::test]
async fn connect_rose_returns_transition() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("C 2043651001", &mut state).await;
    assert_eq!(
        responses,
        vec![
            Response::Output("Connecting to 2043651001...\n".into()),
            Response::Transition(Next::Call(Called::Rose {
                dst: "2043651001".parse::<rose::Address>().unwrap(),
                called: None,
            })),
        ]
    );
}

#[tokio::test]
async fn connect_rose_keeps_leading_zeros_through_the_stack() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("C 0000000001", &mut state).await;
    assert_eq!(
        responses,
        vec![
            Response::Output("Connecting to 0000000001...\n".into()),
            Response::Transition(Next::Call(Called::Rose {
                dst: "0000000001".parse::<rose::Address>().unwrap(),
                called: None,
            })),
        ]
    );
}

#[tokio::test]
async fn connect_rose_takes_an_address_after_the_number_and_nothing_else() {
    let mut ui = make_ui();
    let mut state = test_state();
    assert_eq!(
        ui.process_line("C 2043651001 N0CALL", &mut state).await,
        vec![
            Response::Output("Connecting to N0CALL at 2043651001...\n".into()),
            Response::Transition(Next::Call(Called::Rose {
                dst: "2043651001".parse::<rose::Address>().unwrap(),
                called: Some(id("N0CALL")),
            })),
        ]
    );
    let usage =
        vec![Response::Output(format!("*** Usage: {}\n", super::super::connect::USAGE).into())];
    assert_eq!(ui.process_line("C 2043651001 VIA N1CALL", &mut state).await, usage);
    assert_eq!(ui.process_line("C 0000000001 N0CALL N1CALL", &mut state).await, usage);
}

#[tokio::test]
async fn connect_digits_that_are_neither_port_nor_address() {
    let mut ui = make_ui();
    let mut state = test_state();
    assert_eq!(
        ui.process_line("C 70000 N0CALL", &mut state).await,
        vec![Response::Output(
            "*** CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)\n".into()
        )]
    );
    assert_eq!(
        ui.process_line("C 20436510011", &mut state).await,
        vec![Response::Output(
            "*** CONNECT: 20436510011 is not a port (1-65535) or an X.121 address (10 digits)\n"
                .into()
        )]
    );
}

#[tokio::test]
async fn connect_usage_is_one_line() {
    let mut ui = make_ui();
    let mut state = test_state();
    assert_eq!(
        ui.process_line("C", &mut state).await,
        vec![Response::Output(format!("*** Usage: {}\n", super::super::connect::USAGE).into())]
    );
}

const REPL: &str = r#"
binds "ReplCommands"
command "b*ye" help="Leave" exits=#true
command "sh*ow" returns="int" help="Show" {
    args {
        param "n" type="int"
    }
}
command "p*ick" returns="command" help="Pick" {
    args {
        param "which" type="word"
    }
}
command "f*lag" returns="bool" help="Flag" {
    args {
        param "b" type="bool"
    }
}
"#;

/// The commands the REPL tests define.  Each returns the value it was
/// given, or a command named by a word.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReplCommands {
    Bye,
    Show(Value),
    Flag(Value),
    Pick(String),
}

const REPL_SIGNATURES: &[Signature] = &[
    Signature { operation: "bye", params: &[], quals: &[] },
    Signature { operation: "show", params: &[Reads::required("n", ValueType::Int)], quals: &[] },
    Signature { operation: "flag", params: &[Reads::required("b", ValueType::Bool)], quals: &[] },
    Signature {
        operation: "pick",
        params: &[Reads::required("which", ValueType::Word)],
        quals: &[],
    },
];

impl Bound for ReplCommands {
    const NAME: &'static str = "ReplCommands";

    fn signatures() -> &'static [Signature] {
        REPL_SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        Ok(match operation {
            "bye" => Self::Bye,
            "show" => Self::Show(bound.required("n")?.clone()),
            "flag" => Self::Flag(bound.required("b")?.clone()),
            "pick" => Self::Pick(octets::lossy(&bound.word("which")?)),
            other => return Err(Diagnostic::unknown(other)),
        })
    }
}

#[async_trait]
impl Commands for ReplCommands {
    type Context = ();

    async fn run(
        self,
        _context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        Ok(match self {
            Self::Bye => Evaluated::then(Control::Exit),
            Self::Show(v) | Self::Flag(v) => Evaluated::value(v),
            Self::Pick(which) => Evaluated::value(Value::Command(which.to_ascii_uppercase())),
        })
    }
}

fn repl_ui() -> TextUi {
    use crate::command::definitions_parser::DefinitionsParser;
    use crate::definitions::Binding;
    let mut ui = make_ui();
    let parser = DefinitionsParser::<ReplCommands>::new(Binding::compiled_in(REPL), ());
    ui.stack.push_front(Box::new(parser));
    ui
}

async fn define(ui: &mut TextUi, state: &mut State, signature: &str, body: &[&str]) {
    let name = signature.split_whitespace().next().unwrap();
    let named = name.replace('*', "").to_ascii_uppercase();
    assert_eq!(
        ui.process_line(&format!("def {signature}"), state).await,
        vec![Response::Output(format!("Defining {named}; end ends it\n").into())]
    );
    for line in body {
        assert_eq!(ui.process_line(line, state).await, vec![], "{line}");
    }
    assert_eq!(
        ui.process_line("end", state).await,
        vec![Response::Output(format!("{named} defined\n").into())]
    );
}

#[tokio::test]
async fn a_definition_is_its_signature_and_its_body_until_end() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "sw*eep /n:int=1", &["show [n]"]).await;
    let help = ui.process_line("help", &mut state).await;
    let Response::Output(text) = &help[0] else { panic!("help") };
    assert!(text.contains_str("Macros:") && text.contains_str("SW[EEP]"), "{text}");
    assert_eq!(ui.process_line("sweep", &mut state).await, vec![Response::Output("1\n".into())]);
    assert_eq!(ui.process_line("sw /n=5", &mut state).await, vec![Response::Output("5\n".into())]);
    assert_eq!(
        ui.process_line("end", &mut state).await,
        vec![Response::Output("*** end outside a definition\n".into())]
    );
    assert_eq!(
        ui.process_line("DEF if", &mut state).await,
        vec![Response::Output("*** if is a special form\n".into())]
    );
    ui.process_line("def sw*ing", &mut state).await;
    assert_eq!(
        ui.process_line("end", &mut state).await,
        vec![Response::Output("*** commands SWEEP and SWING both answer to SW\n".into())]
    );
}

#[tokio::test]
async fn a_body_line_is_read_when_it_is_typed() {
    let mut ui = repl_ui();
    let mut state = test_state();
    ui.process_line("def t*est", &mut state).await;
    assert_eq!(
        ui.process_line("nosuchverb", &mut state).await,
        vec![Response::Output("*** Unknown command: nosuchverb\n".into())]
    );
    assert_eq!(
        ui.process_line("show x", &mut state).await,
        vec![Response::Output("*** SHOW: n takes an integer, not \"x\"\n".into())]
    );
    assert_eq!(ui.process_line("show 2", &mut state).await, vec![]);
    assert_eq!(
        ui.process_line("end", &mut state).await,
        vec![Response::Output("TEST defined\n".into())]
    );
    assert_eq!(ui.process_line("test", &mut state).await, vec![Response::Output("2\n".into())]);
}

#[tokio::test]
async fn a_macro_runs_its_body_through_the_stack() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "t*est", &["show 1", "bye", "show 2"]).await;
    assert_eq!(
        ui.process_line("t", &mut state).await,
        vec![Response::Output("1\n".into()), Response::Disconnect]
    );
    assert_eq!(
        ui.process_line("test /x", &mut state).await,
        vec![Response::Output("*** Usage: T[EST]\n".into())]
    );
}

#[tokio::test]
async fn a_flag_is_a_bool_in_the_scope() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "fl*ip /m*ine:bool", &["flag [mine]"]).await;
    assert_eq!(
        ui.process_line("flip /mine", &mut state).await,
        vec![Response::Output("yes\n".into())]
    );
    assert_eq!(ui.process_line("flip", &mut state).await, vec![Response::Output("no\n".into())]);
    assert_eq!(
        ui.process_line("flip /nomine", &mut state).await,
        vec![Response::Output("no\n".into())]
    );
}

#[tokio::test]
async fn a_macro_in_argument_position_is_worth_its_last_line() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "th*ree", &["show 1", "show 3"]).await;
    assert_eq!(
        ui.process_line("show [three]", &mut state).await,
        vec![Response::Output("3\n".into())]
    );
}

#[tokio::test]
async fn a_computed_form_in_a_body_is_bound_in_the_macro_scope() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "ch*oose n:int", &["[pick show] [n]"]).await;
    assert_eq!(ui.process_line("choose 4", &mut state).await, vec![Response::Output("4\n".into())]);
}

#[tokio::test]
async fn a_macro_that_never_ends_is_stopped() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "lo*op", &["loop"]).await;
    assert_eq!(
        ui.process_line("loop", &mut state).await,
        vec![Response::Output("*** LOOP stopped after 64 lines\n".into())]
    );
    define(&mut ui, &mut state, "ca*ll", &["show 1", "loop", "show 2"]).await;
    assert_eq!(
        ui.process_line("call", &mut state).await,
        vec![
            Response::Output("1\n".into()),
            Response::Output("*** LOOP stopped after 64 lines\n".into())
        ],
        "the limit ends the body that called the one that hit it"
    );
}

fn stopped_reading() -> Vec<Response> {
    vec![Response::Output("*** Stopped reading after 64 calls\n".into())]
}

#[tokio::test]
async fn a_macro_whose_default_calls_the_macro_itself_is_not_read_without_end() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "a*a x:int=[aa]", &[]).await;
    assert_eq!(ui.process_line("aa", &mut state).await, stopped_reading());
    assert_eq!(ui.process_line("show 1", &mut state).await, vec![Response::Output("1\n".into())]);
}

#[tokio::test]
async fn two_macros_whose_defaults_call_each_other_are_not_read_without_end() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "mm*m x:int=[nnn]", &[]).await;
    define(&mut ui, &mut state, "nn*n x:int=[mmm]", &[]).await;
    assert_eq!(ui.process_line("mmm", &mut state).await, stopped_reading());
    assert_eq!(ui.process_line("nnn", &mut state).await, stopped_reading());
    assert_eq!(ui.process_line("show 1", &mut state).await, vec![Response::Output("1\n".into())]);
}

#[tokio::test]
async fn the_calls_that_defaults_make_are_counted_together() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "aa*a", &["show 1"]).await;
    for signature in [
        "bb*b x:int=[aaa] y:int=[aaa]",
        "cc*c x:int=[bbb] y:int=[bbb]",
        "dd*d x:int=[ccc] y:int=[ccc]",
        "ee*e x:int=[ddd] y:int=[ddd]",
        "ff*f x:int=[eee] y:int=[eee]",
        "gg*g x:int=[fff] y:int=[fff]",
    ] {
        define(&mut ui, &mut state, signature, &["show [x]"]).await;
    }
    assert_eq!(
        ui.process_line("fff", &mut state).await,
        vec![Response::Output("1\n".into())],
        "fff makes 63 calls"
    );
    assert_eq!(ui.process_line("ggg", &mut state).await, stopped_reading(), "ggg makes 127");
}

#[tokio::test]
async fn a_step_that_fails_ends_every_body_around_it() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "in*ner", &["[pick zz]"]).await;
    define(&mut ui, &mut state, "out*er", &["show 1", "inner", "show 2"]).await;
    assert_eq!(
        ui.process_line("outer", &mut state).await,
        vec![Response::Output("1\n".into()), Response::Output("*** Unknown command: ZZ\n".into())]
    );
}

#[tokio::test]
async fn a_macro_that_calls_another_runs_it_as_it_is_defined_now() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "in*ner old:int", &["show [old]"]).await;
    define(&mut ui, &mut state, "out*er", &["inner 5"]).await;
    assert_eq!(ui.process_line("outer", &mut state).await, vec![Response::Output("5\n".into())]);
    define(&mut ui, &mut state, "in*ner new:int", &["show 1", "show [new]"]).await;
    assert_eq!(
        ui.process_line("outer", &mut state).await,
        vec![Response::Output("1\n".into()), Response::Output("5\n".into())]
    );
}

#[tokio::test]
async fn a_user_who_defines_a_macro_again_is_told_of_the_macros_that_can_no_longer_call_it() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "in*ner n:int", &["show [n]"]).await;
    define(&mut ui, &mut state, "out*er", &["show 1", "inner 5"]).await;
    define(&mut ui, &mut state, "ot*her", &["show 2"]).await;
    ui.process_line("def in*ner", &mut state).await;
    ui.process_line("show 3", &mut state).await;
    assert_eq!(
        ui.process_line("end", &mut state).await,
        vec![Response::Output(
            "INNER defined\nOUTER can no longer be read:\n*** Usage: IN[NER]\n".into()
        )]
    );
    assert_eq!(
        ui.process_line("outer", &mut state).await,
        vec![Response::Output("1\n".into()), Response::Output("*** Usage: IN[NER]\n".into())]
    );
    define(&mut ui, &mut state, "out*er", &["inner"]).await;
    assert_eq!(ui.process_line("outer", &mut state).await, vec![Response::Output("3\n".into())]);
}

#[tokio::test]
async fn what_a_macro_returns_follows_the_macro_that_its_last_line_calls() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "in*ner", &["show 1"]).await;
    define(&mut ui, &mut state, "mi*ddle", &["inner"]).await;
    define(&mut ui, &mut state, "out*er", &["show [middle]"]).await;
    ui.process_line("def in*ner", &mut state).await;
    ui.process_line("flag yes", &mut state).await;
    assert_eq!(
        ui.process_line("end", &mut state).await,
        vec![Response::Output(
            "INNER defined\nOUTER can no longer be read:\n\
             *** SHOW: n takes an integer, not \"[middle]\"\n"
                .into()
        )]
    );
    assert_eq!(
        ui.process_line("flag [middle]", &mut state).await,
        vec![Response::Output("yes\n".into())]
    );
}

#[tokio::test]
async fn proving_a_callsign_authenticates_the_session() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();
    assert_eq!(
        state.proven,
        crate::session::Proven::Nothing,
        "a caller who has proved nothing is nobody in particular"
    );

    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter2");
    let said = said(&answered(&mut ui, &answer, &mut state).await);

    assert!(said.starts_with("SRP OK "), "{said:?}");
    assert_eq!(
        state.proven,
        crate::session::Proven::Callsign(Roles::default()),
        "an SRP proof proves the callsign and grants nothing on its own"
    );
}

#[tokio::test]
async fn a_failed_proof_authenticates_nothing() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();

    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter3");
    assert_eq!(said(&answered(&mut ui, &answer, &mut state).await), "SRP FAIL\n");
    assert_eq!(state.proven, crate::session::Proven::Nothing);
}
