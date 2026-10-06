// SPDX-License-Identifier: ISC

use super::*;
use crate::apps::command::definitions::Diagnostic;
use crate::apps::command::definitions::Invocation;
use crate::apps::command::definitions::Value;
use crate::apps::command::definitions::ValueType;
use crate::apps::command::eval::Bound;
use crate::apps::command::eval::Commands;
use crate::apps::command::eval::Control;
use crate::apps::command::eval::Evaluated;
use crate::apps::command::eval::Reads;
use crate::apps::command::eval::Signature;
use crate::apps::session::Proven;
use crate::apps::session::mode::Next;
use async_trait::async_trait;
use urf::test_util::password_hash;
use urf::test_util::who;

use urf::transport::Endpoint;
use urf::types::rose;
use urf::types::station;

fn make_ui() -> TextUi {
    make_ui_with_auth().0
}

fn make_ui_with_auth() -> (TextUi, urf::auth::AuthService) {
    let (shared, _cancel) = crate::apps::test_helpers::spawn_station();
    let mheard = crate::apps::test_helpers::make_mheard();
    let sessions_view = shared.sessions.view();
    let (monitor_tx, _) = tokio::sync::broadcast::channel(16);
    let connector = shared.connector.clone();

    use super::super::command::CommandStack;
    use super::super::definitions_parser::DefinitionsParser;
    use super::super::node_commands::{NodeCommands, NodeHandles};
    use super::super::service_commands::{CmsCommands, WpCommands, WpHandles};
    use super::super::station_commands::{StationCommands, StationHandles};
    use crate::apps::command::definitions::Binding;
    let node = DefinitionsParser::<NodeCommands>::new(
        Binding::compiled_in(super::super::node_commands::DEFINITIONS),
        NodeHandles {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            connector: shared.connector.clone(),
            my_id: shared.my_id.clone(),
            my_alias: shared.my_alias.clone(),
            config: std::sync::Arc::clone(&shared.config),
            monitor_log: shared.monitor_log.clone(),
            started_at: jiff::Timestamp::constant(1_699_996_339, 0),
            sessions: sessions_view.clone(),
            mheard: mheard.clone(),
        },
    );
    let station = DefinitionsParser::<StationCommands>::new(
        Binding::compiled_in(super::super::station_commands::DEFINITIONS),
        StationHandles {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_000, 0)),
            timezone: jiff::tz::TimeZone::UTC,
            connector: shared.connector.clone(),
            mheard: mheard.clone(),
        },
    );
    let wp = DefinitionsParser::<WpCommands>::new(
        Binding::compiled_in(super::super::service_commands::WP),
        WpHandles { wp: shared.wp.clone() },
    );
    let cms = DefinitionsParser::<CmsCommands>::new(
        Binding::compiled_in(super::super::service_commands::CMS),
        (),
    );
    let parsers: Vec<Box<dyn super::super::command::CommandParser>> =
        vec![Box::new(station), Box::new(wp), Box::new(cms), Box::new(node)];
    let stack = CommandStack::new(parsers);

    let ui = TextUi::new(
        shared.auth.clone(),
        super::super::sysop_commands::SysopHandles {
            config: std::sync::Arc::clone(&shared.config),
            sessions: shared.sessions.view(),
            hadr: shared.hadr.clone(),
            monitor_tx: monitor_tx.clone(),
            forward: None,
            capture: urf::monitor::Capture::default(),
        },
        stack,
        None,
        monitor_tx,
        connector,
    );
    (ui, shared.auth.clone())
}

const NODE_HELP: &str = concat!(
    "Session:\n",
    "  B[YE]       Disconnect from node\n",
    "  C[ONNECT]   Connect to a station or X.121 address\n",
    "  EX[IT]      Disconnect from node\n",
    "  IDLE[TIME]  Set idle timeout\n",
    "  LIS[TEN]    Set listen ports\n",
    "  PAC[LEN]    Set packet length\n",
    "  PASS[WORD]  Authenticate as sysop\n",
    "  Q[UIT]      Disconnect from node\n",
    "Info:\n",
    "  ?           List the command names\n",
    "  DATE        Current date and time\n",
    "  DUMP        Diagnostic dump\n",
    "  H[ELP]      Display available commands\n",
    "  I[NFO]      Node information\n",
    "  LINKED      Gateway sessions\n",
    "  S[TATS]     Port statistics\n",
    "  U[SERS]     Active sessions\n",
    "  V[ERSION]   Software version\n",
    "NET/ROM:\n",
    "  L[INKS]     Live links and circuits\n",
    "  N[ODES]     NET/ROM nodes\n",
    "  R[OUTES]    NET/ROM neighbors\n",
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
    "  NC          connect\n",
    "  TIME        date\n",
    "  WHO         users\n",
);

fn test_state() -> State {
    State::new(
        station::Id::parse("N7LEM").unwrap(),
        Proven::Nothing,
        station::Id::parse("N7LEM").unwrap(),
    )
}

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
        crate::apps::command::definitions::Definitions::parse(OWN)
            .unwrap()
            .aligned_with(UiCommands::signatures()),
        Ok(())
    );
    let own = crate::apps::command::definitions::Definitions::parse(OWN).unwrap();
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
    assert_eq!(responses, vec![Response::Output(format!("noded {}\n", env!("CARGO_PKG_VERSION")))]);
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
    // When chat is not configured, the ChatParser is not in the
    // stack, so CHAT is an unknown command.
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("CHAT", &mut state).await;
    assert_eq!(responses, vec![Response::Output("*** Unknown command: CHAT\n".into())]);
}

#[tokio::test]
async fn bbs_unknown_when_not_configured() {
    // When mail/BBS is not configured, the MailParser is not in
    // the stack, so BBS is an unknown command.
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
            Response::Transition(Next::Call(Endpoint::Netrom {
                dst: id("N0CALL"),
                user: id("N7LEM"),
            })),
        ]
    );
}

/// The one line a station with the caller's password would send
/// in answer to `challenge`.
fn prove(challenge: &str, call: &str, password: &str) -> String {
    use urf::types::crypto::srp;
    let mut words = challenge.split_whitespace();
    assert_eq!(words.next(), Some("SRP"), "the challenge names SRP: {challenge:?}");
    let salt = hex::decode(words.next().expect("a salt")).expect("hex");
    let b_pub = hex::decode(words.next().expect("a public ephemeral")).expect("hex");
    let client =
        srp::ClientSession::new(&mut rand::thread_rng(), call.as_bytes(), password.as_bytes());
    let a_pub = hex::encode(client.public_ephemeral());
    let (m1, _) = client.process_challenge(&salt, &b_pub).unwrap();
    format!("{a_pub} {}", hex::encode(m1))
}

fn said(responses: &[Response]) -> String {
    responses
        .iter()
        .filter_map(|r| match r {
            Response::Output(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

async fn answered(ui: &mut TextUi, line: &str, state: &mut State) -> Vec<Response> {
    let Some(token) = ui.to_collect() else { panic!("PASSWORD left no challenge to answer") };
    ui.proving(line, state, token).await
}

#[tokio::test]
async fn a_station_with_no_credential_is_told_there_is_nothing_to_prove() {
    let (mut ui, _auth) = make_ui_with_auth();
    let mut state = test_state();

    let responses = ui.process_line("PASSWORD", &mut state).await;

    assert_eq!(said(&responses), "N7LEM has nothing to prove with\n");
    assert!(!state.proven.sysop());
}

#[tokio::test]
async fn a_proven_station_holding_the_role_becomes_sysop() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&password_hash(), &who("N7LEM"), "hunter2").await.unwrap();
    auth.grant(&who("N7LEM"), urf::identity::Role::Sysop).unwrap();
    let mut state = test_state();

    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter2");
    let said = said(&answered(&mut ui, &answer, &mut state).await);

    assert!(said.starts_with("SRP OK "), "{said:?}");
    assert!(state.proven.sysop(), "the role is held, so proving it makes a sysop");
}

#[tokio::test]
async fn a_proven_station_without_the_role_is_no_sysop() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&password_hash(), &who("N7LEM"), "hunter2").await.unwrap();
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
    auth.set_password(&password_hash(), &who("N7LEM"), "hunter2").await.unwrap();
    auth.grant(&who("N7LEM"), urf::identity::Role::Sysop).unwrap();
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
    auth.set_password(&password_hash(), &who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();

    ui.process_line("PASSWORD", &mut state).await;
    let responses = answered(&mut ui, "hunter2", &mut state).await;

    assert_eq!(said(&responses), "SRP FAIL\n");
    assert!(!state.proven.sysop());
}

#[tokio::test]
async fn ports_returns_output() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("PORTS", &mut state).await;
    assert_eq!(
        responses,
        vec![Response::Output(
            concat!(
                "Ports:\n",
                "  1 vhf0     -         test:vhf0\n",
                "  2 vhf1     -         test:vhf1\n",
                "  3 udp0     -         test:udp0\n",
            )
            .into()
        )]
    );
}

#[tokio::test]
async fn paclen_show() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("PACLEN", &mut state).await;
    assert_eq!(responses, vec![Response::Output("Paclen: default\n".into())]);
}

#[tokio::test]
async fn paclen_set() {
    let mut ui = make_ui();
    let mut state = test_state();
    let responses = ui.process_line("PACLEN 128", &mut state).await;
    assert_eq!(responses, vec![Response::Output("Paclen: 128\n".into())]);
    assert_eq!(state.paclen.get(), std::num::NonZeroU16::new(128));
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
            Response::Transition(Next::Call(Endpoint::Rose {
                dst: rose::Address::parse("2043651001").unwrap(),
                user: id("N7LEM"),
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
            Response::Transition(Next::Call(Endpoint::Rose {
                dst: rose::Address::parse("0000000001").unwrap(),
                user: id("N7LEM"),
                called: None,
            })),
        ]
    );
}

#[tokio::test]
async fn connect_rose_takes_a_callsign_after_the_number_and_nothing_else() {
    let mut ui = make_ui();
    let mut state = test_state();
    assert_eq!(
        ui.process_line("C 2043651001 N0CALL", &mut state).await,
        vec![
            Response::Output("Connecting to N0CALL at 2043651001...\n".into()),
            Response::Transition(Next::Call(Endpoint::Rose {
                dst: rose::Address::parse("2043651001").unwrap(),
                user: id("N7LEM"),
                called: Some(id("N0CALL")),
            })),
        ]
    );
    let usage = vec![Response::Output(format!("*** Usage: {}\n", super::super::connect::USAGE))];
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
        vec![Response::Output(format!("*** Usage: {}\n", super::super::connect::USAGE))]
    );
}

fn id(s: &str) -> station::Id {
    station::Id::parse(s).unwrap()
}

// ── Macros ──────────────────────────────────────────────────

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

/// The commands the REPL tests define: what each is worth is the
/// value it was given, or a command named by a word.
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
            "pick" => Self::Pick(bound.word("which")?),
            other => return Err(Diagnostic::Unknown(other.to_owned())),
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
    use crate::apps::command::definitions::Binding;
    use crate::apps::node::definitions_parser::DefinitionsParser;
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
        vec![Response::Output(format!("Defining {named}; end ends it\n"))]
    );
    for line in body {
        assert_eq!(ui.process_line(line, state).await, vec![], "{line}");
    }
    assert_eq!(
        ui.process_line("end", state).await,
        vec![Response::Output(format!("{named} defined\n"))]
    );
}

#[tokio::test]
async fn a_definition_is_its_signature_and_its_body_until_end() {
    let mut ui = repl_ui();
    let mut state = test_state();
    define(&mut ui, &mut state, "sw*eep /n:int=1", &["show [n]"]).await;
    let help = ui.process_line("help", &mut state).await;
    let Response::Output(text) = &help[0] else { panic!("help") };
    assert!(text.contains("Macros:") && text.contains("SW[EEP]"), "{text}");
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
async fn proving_a_callsign_authenticates_the_session() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&password_hash(), &who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();
    assert!(
        !state.proven.authenticated(),
        "a caller who has proved nothing is nobody in particular"
    );

    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter2");
    let said = said(&answered(&mut ui, &answer, &mut state).await);

    assert!(said.starts_with("SRP OK "), "{said:?}");
    assert!(state.proven.authenticated(), "an SRP proof proves the callsign");
    assert!(!state.proven.sysop(), "proving who you are grants nothing on its own");
}

#[tokio::test]
async fn a_failed_proof_authenticates_nothing() {
    let (mut ui, auth) = make_ui_with_auth();
    auth.set_password(&password_hash(), &who("N7LEM"), "hunter2").await.unwrap();
    let mut state = test_state();

    let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
    let answer = prove(&challenge, "N7LEM", "hunter3");
    assert_eq!(said(&answered(&mut ui, &answer, &mut state).await), "SRP FAIL\n");
    assert!(!state.proven.authenticated());
}
