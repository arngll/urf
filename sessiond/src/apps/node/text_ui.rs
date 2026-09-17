// SPDX-License-Identifier: MIT

//! Node text UI: sans-IO command dispatch layer.
//!
//! Design: [node-mvc](/docs/design/node-mvc.md)
//!
//! [`TextUi`] holds decomposed handles (for sysop authentication)
//! and a [`CommandStack`](super::command::CommandStack) of composable
//! parsers.  The [`process_line`](TextUi::process_line) entry point
//! parses each input line and returns `Vec<Response>` — the mode's
//! IO loop sends each response to the user without the TextUi knowing
//! how IO works.
//!
//! The winnow parser does **direct dispatch**: when it recognizes a
//! command token it immediately calls the controller method, formats
//! the result, and pushes responses.  No intermediate `Command` enum.
//!
//! This is the same pattern as [`bbs::TextUi`](crate::apps::bbs::TextUi).

use crate::types::station;

use tokio::sync::broadcast;

use crate::core::monitor::MonitorFrame;
use crate::core::services::forward::ForwardHandle;

use crate::apps::session::State;
use crate::apps::session::mode::Next;

// ── Response ─────────────────────────────────────────────────────────

/// Responses produced by the node text UI for the caller to handle.
#[derive(Debug, PartialEq)]
pub enum Response {
    /// Text to send to the user.
    Output(String),
    /// Re-display the node command prompt.
    Prompt,
    /// End the session (BYE / QUIT).
    Disconnect,
    /// Switch to another session mode.
    Transition(Next),
}

// ── TextUi ───────────────────────────────────────────────────────

/// Internal state for multi-step interactions.
enum UiState {
    /// Normal command dispatch.
    Normal,
    /// Waiting for the caller's proof of the challenge sent.
    AwaitingProof(crate::identity::Token),
    /// Between `def name` and its `end`.
    Defining(Box<crate::apps::command::macros::Definition>),
}

/// Node command text UI.
///
/// Design: [composable-commands](/docs/design/composable-commands.md)
///
/// Wraps a [`CommandStack`](super::command::CommandStack) of composable
/// parsers with decomposed handles for sysop authentication.  Each
/// call to [`process_line`](Self::process_line) parses one line through
/// the stack and returns `Vec<Response>` for the mode to send to IO.
///
/// PASSWORD is handled directly (it modifies `UiState`).  All other
/// commands dispatch through the stack.
/// The text UI's own commands: HELP and ?, which need the whole stack,
/// and PASSWORD, which changes the UI's state.
const OWN: &str = include_str!("definitions/ui.kdl");

/// What the text UI does itself, bound from `definitions/ui.kdl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UiCommands {
    Help,
    Names,
    Password,
}

impl crate::apps::command::eval::Bound for UiCommands {
    const NAME: &'static str = "UiCommands";

    fn signatures() -> &'static [crate::apps::command::eval::Signature] {
        use crate::apps::command::eval::Signature;
        &[
            Signature { operation: "help", params: &[], quals: &[] },
            Signature { operation: "names", params: &[], quals: &[] },
            Signature { operation: "password", params: &[], quals: &[] },
        ]
    }

    fn bind(
        operation: &str,
        _bound: &crate::apps::command::definitions::Invocation<'_>,
    ) -> Result<Self, crate::apps::command::definitions::Diagnostic> {
        match operation {
            "help" => Ok(Self::Help),
            "names" => Ok(Self::Names),
            "password" => Ok(Self::Password),
            other => Err(crate::apps::command::definitions::Diagnostic::Unknown(other.to_owned())),
        }
    }
}

pub struct TextUi {
    /// Decomposed handles for sysop challenge/password and parser construction.
    config: &'static station::Config,
    auth: crate::apps::auth::AuthService,
    hadr: crate::store::hadr::Handle,
    monitor_tx: broadcast::Sender<MonitorFrame>,
    forward: Option<ForwardHandle>,
    monitor_file_cancel:
        std::sync::Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
    stack: super::command::CommandStack,
    own: crate::apps::command::definitions::Definitions,
    macros: std::sync::Arc<std::sync::Mutex<crate::apps::command::macros::Macros>>,
    ui_state: UiState,
}

impl TextUi {
    /// Create a new text UI with decomposed handles and a command stack.
    pub(crate) fn new(
        config: &'static station::Config,
        auth: crate::apps::auth::AuthService,
        hadr: crate::store::hadr::Handle,
        monitor_tx: broadcast::Sender<MonitorFrame>,
        forward: Option<ForwardHandle>,
        stack: super::command::CommandStack,
    ) -> Self {
        let macros = std::sync::Arc::new(std::sync::Mutex::new(
            crate::apps::command::macros::Macros::default(),
        ));
        let mut stack = stack;
        stack.push_front(Box::new(super::macro_parser::MacroParser::new(macros.clone())));
        Self {
            config,
            auth,
            hadr,
            monitor_tx,
            forward,
            monitor_file_cancel: std::sync::Arc::new(std::sync::Mutex::new(None)),
            own: crate::apps::command::definitions::Definitions::parse(OWN)
                .expect("the text UI's definitions are checked by their test"),
            stack,
            macros,
            ui_state: UiState::Normal,
        }
    }

    /// Parse and dispatch a single command line.
    ///
    /// Returns a vec of responses for the mode to send to IO.
    /// Session-local commands (LISTEN, PACLEN, IDLETIME) modify
    /// `session` state directly.
    pub async fn process_line(&mut self, line: &str, session: &mut State) -> Vec<Response> {
        match &self.ui_state {
            UiState::Normal => self.dispatch_normal(line, session).await,
            UiState::AwaitingProof(_) => {
                // Take the token out of the state.
                let UiState::AwaitingProof(token) =
                    std::mem::replace(&mut self.ui_state, UiState::Normal)
                else {
                    unreachable!()
                };
                self.verify_proof(line, session, token).await
            }
            UiState::Defining(_) => {
                let UiState::Defining(mut definition) =
                    std::mem::replace(&mut self.ui_state, UiState::Normal)
                else {
                    unreachable!()
                };
                match definition.line(line, &self.stack) {
                    Ok(crate::apps::command::macros::Step::More) => {
                        self.ui_state = UiState::Defining(definition);
                        vec![]
                    }
                    Ok(crate::apps::command::macros::Step::Done(defined)) => {
                        let name = defined.verb.name.clone();
                        match self.macros.lock().unwrap_or_else(|e| e.into_inner()).define(*defined)
                        {
                            Ok(()) => {
                                vec![
                                    Response::Output(format!("{name} defined\n")),
                                    Response::Prompt,
                                ]
                            }
                            Err(e) => {
                                vec![Response::Output(format!("*** {e}\n")), Response::Prompt]
                            }
                        }
                    }
                    Err(e) => {
                        self.ui_state = UiState::Defining(definition);
                        vec![Response::Output(format!("{e}\n"))]
                    }
                }
            }
        }
    }

    /// Dispatch a line in normal mode.
    async fn dispatch_normal(&mut self, line: &str, session: &mut State) -> Vec<Response> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return vec![Response::Prompt];
        }

        let (word, rest) = trimmed.split_once(char::is_whitespace).unwrap_or((trimmed, ""));
        if word.eq_ignore_ascii_case("def") {
            return match crate::apps::command::macros::Definition::start(rest) {
                Ok(definition) => {
                    let name = definition.name().to_owned();
                    self.ui_state = UiState::Defining(Box::new(definition));
                    vec![Response::Output(format!("Defining {name}; end ends it\n"))]
                }
                Err(e) => vec![Response::Output(format!("*** {e}\n")), Response::Prompt],
            };
        }
        if word.eq_ignore_ascii_case("end") {
            return vec![
                Response::Output("*** end outside a definition\n".into()),
                Response::Prompt,
            ];
        }

        // PASSWORD is handled directly — it modifies TextUi state
        // (multi-step challenge/response flow).  HELP is handled
        // directly — it needs the full stack to collect help entries
        // from all active parsers.
        use crate::apps::command::eval::Bound;
        match self.own.resolve(trimmed) {
            Ok(bound) => match UiCommands::bind(&bound.verb.bind, &bound) {
                Ok(UiCommands::Password) => return self.handle_password(session).await,
                Ok(UiCommands::Help) => return self.format_help(),
                Ok(UiCommands::Names) => return self.format_names(),
                Err(shown) => {
                    return vec![Response::Output(format!("{shown}\n")), Response::Prompt];
                }
            },
            Err(crate::apps::command::definitions::Diagnostic::Unknown(_)) => {}
            Err(shown) => return vec![Response::Output(format!("{shown}\n")), Response::Prompt],
        }

        // Dispatch through the composable command stack.
        self.stack.dispatch(trimmed, session).await
    }

    /// Format dynamic categorized help from all parsers in the stack.
    fn format_help(&self) -> Vec<Response> {
        let mut entries = self.own.help();
        entries.extend(self.stack.help_entries());
        let text = super::command::format_help(&entries);
        vec![Response::Output(text), Response::Prompt]
    }

    fn format_names(&self) -> Vec<Response> {
        let mut names = self.stack.names();
        names.extend(
            self.own.commands().iter().filter(|c| c.bind != "names").map(|c| c.name.clone()),
        );
        vec![Response::Output(super::command::format_names(names)), Response::Prompt]
    }

    /// Handle the PASSWORD command (the caller proves who they are).
    async fn handle_password(&mut self, session: &State) -> Vec<Response> {
        use crate::types::crypto::srp;
        let call = session.id.to_string();
        match self.auth.srp_challenge(&call).await {
            Some(challenge) => {
                let line = format!(
                    "SRP {} {}\n",
                    srp::to_hex(&challenge.salt),
                    srp::to_hex(&challenge.b_pub)
                );
                self.ui_state = UiState::AwaitingProof(challenge.token);
                vec![Response::Output(line)]
            }
            None => vec![
                Response::Output(format!("{call} has nothing to prove with\n")),
                Response::Prompt,
            ],
        }
    }

    // ── Sysop password ──────────────────────────────────────────

    /// Verify a sysop password response.
    ///
    /// On success, creates the sysop's definitions parser
    /// and pushes it to the front of the command stack — this is the
    /// structural guarantee that sysop commands are only available
    /// after authentication.
    async fn verify_proof(
        &mut self,
        line: &str,
        session: &mut State,
        token: crate::identity::Token,
    ) -> Vec<Response> {
        use crate::types::crypto::srp;
        let offered = line
            .trim()
            .split_once(' ')
            .and_then(|(a_pub, m1)| Some((srp::from_hex(a_pub).ok()?, srp::from_hex(m1).ok()?)));
        let proven = match offered {
            Some((a_pub, m1)) => self.auth.finish_srp(token, &a_pub, &m1).await,
            None => None,
        };
        let Some(proven) = proven else {
            return vec![Response::Output("SRP FAIL\n".into()), Response::Prompt];
        };
        let mut said =
            vec![Response::Output(format!("SRP OK {}\n", srp::to_hex(&proven.server_proof)))];
        if self.auth.is_sysop(&session.id.to_string()).await {
            session.set_sysop(true);
            let sysop = super::definitions_parser::DefinitionsParser::<
                super::sysop_commands::SysopCommands,
            >::new(
                crate::apps::command::definitions::Definitions::parse(
                    super::sysop_commands::DEFINITIONS,
                )
                .expect("the sysop definitions are checked by their test"),
                super::sysop_commands::SysopHandles {
                    config: self.config,
                    hadr: self.hadr.clone(),
                    monitor_tx: self.monitor_tx.clone(),
                    forward: self.forward.clone(),
                    monitor_file_cancel: self.monitor_file_cancel.clone(),
                },
            )
            .expect("sysop.kdl binds SysopCommands");
            self.stack.push_front(Box::new(sysop));
            said.push(Response::Output("Ok\n".into()));
        }
        said.push(Response::Prompt);
        said
    }
}

// ── Tests ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::definitions::{Diagnostic, Invocation, Value, ValueType};
    use crate::apps::command::eval::{
        Bound, BoxFuture, Commands, Control, Evaluated, Reads, Signature,
    };
    use crate::apps::session::Proven;

    use crate::core::transport::Endpoint;
    use crate::types::{rose, station};

    fn make_ui() -> TextUi {
        make_ui_with_auth().0
    }

    fn make_ui_with_auth() -> (TextUi, crate::apps::auth::AuthService) {
        let (shared, _cancel) = crate::apps::test_helpers::spawn_station();
        let mheard = crate::apps::test_helpers::make_mheard();
        let sessions_view = shared.sessions.view();
        let (monitor_tx, _) = tokio::sync::broadcast::channel(16);

        use super::super::command::CommandStack;
        use super::super::definitions_parser::DefinitionsParser;
        use super::super::node_commands::{NodeCommands, NodeHandles};
        use super::super::service_commands::{CmsCommands, WpCommands, WpHandles};
        use super::super::station_commands::{StationCommands, StationHandles};
        use crate::apps::command::definitions::Definitions;
        let node = DefinitionsParser::<NodeCommands>::new(
            Definitions::parse(super::super::node_commands::DEFINITIONS).unwrap(),
            NodeHandles {
                my_id: shared.my_id.clone(),
                my_alias: shared.my_alias.clone(),
                config: shared.config,
                monitor_log: shared.monitor_log.clone(),
                started_at: jiff::Timestamp::now(),
                sessions: sessions_view.clone(),
                mheard: mheard.clone(),
            },
        )
        .unwrap();
        let station = DefinitionsParser::<StationCommands>::new(
            Definitions::parse(super::super::station_commands::DEFINITIONS).unwrap(),
            StationHandles { connector: shared.connector.clone(), mheard: mheard.clone() },
        )
        .unwrap();
        let wp = DefinitionsParser::<WpCommands>::new(
            Definitions::parse(super::super::service_commands::WP).unwrap(),
            WpHandles { my_id: shared.my_id.clone(), wp: shared.wp.clone() },
        )
        .unwrap();
        let cms = DefinitionsParser::<CmsCommands>::new(
            Definitions::parse(super::super::service_commands::CMS).unwrap(),
            (),
        )
        .unwrap();
        let parsers: Vec<Box<dyn super::super::command::CommandParser>> =
            vec![Box::new(station), Box::new(wp), Box::new(cms), Box::new(node)];
        let stack = CommandStack::new(parsers);

        let ui = TextUi::new(
            shared.config,
            shared.auth.clone(),
            shared.hadr.clone(),
            monitor_tx,
            None,
            stack,
        );
        (ui, shared.auth.clone())
    }

    fn test_state() -> State {
        State::new(
            station::Id::parse("N7LEM").unwrap(),
            Proven::nothing(),
            station::Id::parse("N7LEM").unwrap(),
        )
    }

    #[tokio::test]
    async fn empty_input_gives_prompt() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("", &mut state).await;
        assert_eq!(responses, vec![Response::Prompt]);
    }

    #[tokio::test]
    async fn whitespace_input_gives_prompt() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("   ", &mut state).await;
        assert_eq!(responses, vec![Response::Prompt]);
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
        assert_eq!(responses.len(), 2);
        let text = match &responses[0] {
            Response::Output(s) => s.clone(),
            other => panic!("expected Output, got {other:?}"),
        };
        // Categorized help should have category headers.
        assert!(text.contains("Session:\n"), "should have Session category");
        assert!(text.contains("Info:\n"), "should have Info category");
        assert!(text.contains("Ports:\n"), "should have Ports category");
        // Commands should appear under their categories.
        assert!(text.contains("B[YE]"), "should list BYE");
        assert!(text.contains("H[ELP]"), "should list HELP");
        assert!(text.contains("P[ORTS]"), "should list PORTS");
        assert_eq!(responses[1], Response::Prompt);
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
        let Response::Output(text) = &help[0] else { panic!("help") };
        assert!(text.contains("  H[ELP]"), "{text}");
        assert!(text.contains("  PASS[WORD]"), "{text}");
        assert_eq!(
            ui.process_line("help me", &mut state).await,
            vec![Response::Output("*** Usage: H[ELP]\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_question_mark_lists_the_command_names_as_linbpq_does() {
        let mut ui = make_ui();
        let mut state = test_state();
        assert_eq!(
            ui.process_line("?", &mut state).await,
            vec![
                Response::Output(
                    concat!(
                        "BYE CAL CMS CONNECT DUMP FLMSG HELP IDLETIME INFO LINKED LINKS LISTEN MHEARD\n",
                        "MHL MHLV MHU MHUV MHV NODES PACLEN PASSWORD PORTS QUIT ROUTES STATS USERS\n",
                        "VERSION WP\n",
                    )
                    .into()
                ),
                Response::Prompt
            ]
        );
    }

    #[tokio::test]
    async fn version_returns_output_and_prompt() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("VERSION", &mut state).await;
        assert_eq!(responses, vec![Response::Output("noded 1.0\n".into()), Response::Prompt,]);
    }

    #[tokio::test]
    async fn unknown_command_shows_error() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("XYZZY", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown command")));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn chat_unknown_when_not_configured() {
        // When chat is not configured, the ChatParser is not in the
        // stack, so CHAT is an unknown command.
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("CHAT", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown")));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn bbs_unknown_when_not_configured() {
        // When mail/BBS is not configured, the MailParser is not in
        // the stack, so BBS is an unknown command.
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("BBS", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown")));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn connect_returns_transition() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("C N0CALL", &mut state).await;
        // Should have output message then transition.
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Connecting")));
        assert!(matches!(
            &responses[1],
            Response::Transition(Next::Call(crate::core::transport::Endpoint::Netrom { .. }))
        ));
    }

    /// The one line a station with the caller's password would send
    /// in answer to `challenge`.
    fn prove(challenge: &str, call: &str, password: &str) -> String {
        use crate::types::crypto::srp;
        let mut words = challenge.split_whitespace();
        assert_eq!(words.next(), Some("SRP"), "the challenge names SRP: {challenge:?}");
        let salt = srp::from_hex(words.next().expect("a salt")).expect("hex");
        let b_pub = srp::from_hex(words.next().expect("a public ephemeral")).expect("hex");
        let mut client = srp::ClientSession::new(call.as_bytes(), password.as_bytes());
        let a_pub = srp::to_hex(client.public_ephemeral());
        let m1 = srp::to_hex(&client.process_challenge(&salt, &b_pub));
        format!("{a_pub} {m1}")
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

    #[tokio::test]
    async fn a_station_with_no_credential_is_told_there_is_nothing_to_prove() {
        let (mut ui, _auth) = make_ui_with_auth();
        let mut state = test_state();

        let responses = ui.process_line("PASSWORD", &mut state).await;

        assert_eq!(said(&responses), "N7LEM has nothing to prove with\n");
        assert_eq!(responses.last(), Some(&Response::Prompt));
        assert!(!state.sysop);
    }

    #[tokio::test]
    async fn a_proven_station_holding_the_role_becomes_sysop() {
        let (mut ui, auth) = make_ui_with_auth();
        auth.set_password("N7LEM", "hunter2").await.unwrap();
        auth.grant("N7LEM", crate::identity::Role::Sysop).await.unwrap();
        let mut state = test_state();

        let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
        let answer = prove(&challenge, "N7LEM", "hunter2");
        let said = said(&ui.process_line(&answer, &mut state).await);

        assert!(said.starts_with("SRP OK "), "{said:?}");
        assert!(state.sysop, "the role is held, so proving it makes a sysop");
    }

    #[tokio::test]
    async fn a_proven_station_without_the_role_is_no_sysop() {
        let (mut ui, auth) = make_ui_with_auth();
        auth.set_password("N7LEM", "hunter2").await.unwrap();
        let mut state = test_state();

        let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
        let answer = prove(&challenge, "N7LEM", "hunter2");
        let said = said(&ui.process_line(&answer, &mut state).await);

        assert!(said.starts_with("SRP OK "), "{said:?}");
        assert!(!state.sysop, "proving who you are grants nothing on its own");
    }

    #[tokio::test]
    async fn a_wrong_password_proves_nothing() {
        let (mut ui, auth) = make_ui_with_auth();
        auth.set_password("N7LEM", "hunter2").await.unwrap();
        auth.grant("N7LEM", crate::identity::Role::Sysop).await.unwrap();
        let mut state = test_state();

        let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
        let answer = prove(&challenge, "N7LEM", "hunter3");
        let responses = ui.process_line(&answer, &mut state).await;

        assert_eq!(said(&responses), "SRP FAIL\n");
        assert!(!state.sysop);
    }

    #[tokio::test]
    async fn a_line_that_is_no_proof_at_all_proves_nothing() {
        let (mut ui, auth) = make_ui_with_auth();
        auth.set_password("N7LEM", "hunter2").await.unwrap();
        let mut state = test_state();

        ui.process_line("PASSWORD", &mut state).await;
        let responses = ui.process_line("hunter2", &mut state).await;

        assert_eq!(said(&responses), "SRP FAIL\n");
        assert!(!state.sysop);
    }

    #[tokio::test]
    async fn ports_returns_output() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("PORTS", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(_)));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn paclen_show() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("PACLEN", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Paclen")));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn paclen_set() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("PACLEN 128", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(_)));
        assert_eq!(responses[1], Response::Prompt);
        assert_eq!(state.paclen, 128);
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
        let usage = vec![
            Response::Output(format!("*** Usage: {}\n", super::super::connect::USAGE)),
            Response::Prompt,
        ];
        assert_eq!(ui.process_line("C 2043651001 VIA N1CALL", &mut state).await, usage);
        assert_eq!(ui.process_line("C 0000000001 N0CALL N1CALL", &mut state).await, usage);
    }

    #[tokio::test]
    async fn connect_digits_that_are_neither_port_nor_address() {
        let mut ui = make_ui();
        let mut state = test_state();
        assert_eq!(
            ui.process_line("C 70000 N0CALL", &mut state).await,
            vec![
                Response::Output(
                    "*** CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)\n"
                        .into()
                ),
                Response::Prompt,
            ]
        );
        assert_eq!(
            ui.process_line("C 20436510011", &mut state).await,
            vec![
                Response::Output(
                    "*** CONNECT: 20436510011 is not a port (1-65535) or an X.121 address (10 digits)\n"
                        .into()
                ),
                Response::Prompt,
            ]
        );
    }

    #[tokio::test]
    async fn connect_usage_is_one_line() {
        let mut ui = make_ui();
        let mut state = test_state();
        assert_eq!(
            ui.process_line("C", &mut state).await,
            vec![
                Response::Output(format!("*** Usage: {}\n", super::super::connect::USAGE)),
                Response::Prompt,
            ]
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
        Signature {
            operation: "show",
            params: &[Reads::required("n", ValueType::Int)],
            quals: &[],
        },
        Signature {
            operation: "flag",
            params: &[Reads::required("b", ValueType::Bool)],
            quals: &[],
        },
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

    impl Commands for ReplCommands {
        type Context = ();

        fn run<'a>(
            self,
            _context: &'a mut Self::Context,
            _state: &'a mut State,
        ) -> BoxFuture<'a, Result<Evaluated, Diagnostic>> {
            let result = Ok(match self {
                Self::Bye => Evaluated::then(Control::Exit),
                Self::Show(v) | Self::Flag(v) => Evaluated::value(v),
                Self::Pick(which) => Evaluated::value(Value::Command(which.to_ascii_uppercase())),
            });
            Box::pin(async move { result })
        }
    }

    fn repl_ui() -> TextUi {
        use crate::apps::command::definitions::Definitions;
        use crate::apps::node::definitions_parser::DefinitionsParser;
        let mut ui = make_ui();
        ui.stack.push_front(Box::new(
            DefinitionsParser::<ReplCommands>::new(Definitions::parse(REPL).unwrap(), ()).unwrap(),
        ));
        ui
    }

    async fn define(ui: &mut TextUi, state: &mut State, signature: &str, body: &[&str]) {
        let name = signature.split_whitespace().next().unwrap();
        assert_eq!(
            ui.process_line(&format!("def {signature}"), state).await,
            vec![Response::Output(format!(
                "Defining {}; end ends it\n",
                name.replace('*', "").to_ascii_uppercase()
            ))]
        );
        for line in body {
            assert_eq!(ui.process_line(line, state).await, vec![], "{line}");
        }
        assert_eq!(
            ui.process_line("end", state).await,
            vec![
                Response::Output(format!(
                    "{} defined\n",
                    name.replace('*', "").to_ascii_uppercase()
                )),
                Response::Prompt
            ]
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
        assert_eq!(
            ui.process_line("sweep", &mut state).await,
            vec![Response::Output("1\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("sw /n=5", &mut state).await,
            vec![Response::Output("5\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("end", &mut state).await,
            vec![Response::Output("*** end outside a definition\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("DEF if", &mut state).await,
            vec![Response::Output("*** if is a special form\n".into()), Response::Prompt]
        );
        ui.process_line("def sw*ing", &mut state).await;
        assert_eq!(
            ui.process_line("end", &mut state).await,
            vec![
                Response::Output("*** commands SWEEP and SWING both answer to SW\n".into()),
                Response::Prompt
            ]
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
            vec![Response::Output("TEST defined\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("test", &mut state).await,
            vec![Response::Output("2\n".into()), Response::Prompt]
        );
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
            vec![Response::Output("*** Usage: T[EST]\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_flag_is_a_bool_in_the_scope() {
        let mut ui = repl_ui();
        let mut state = test_state();
        define(&mut ui, &mut state, "fl*ip /m*ine:bool", &["flag [mine]"]).await;
        assert_eq!(
            ui.process_line("flip /mine", &mut state).await,
            vec![Response::Output("yes\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("flip", &mut state).await,
            vec![Response::Output("no\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("flip /nomine", &mut state).await,
            vec![Response::Output("no\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_macro_in_argument_position_is_worth_its_last_line() {
        let mut ui = repl_ui();
        let mut state = test_state();
        define(&mut ui, &mut state, "th*ree", &["show 1", "show 3"]).await;
        assert_eq!(
            ui.process_line("show [three]", &mut state).await,
            vec![Response::Output("3\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_computed_form_in_a_body_is_bound_in_the_macro_scope() {
        let mut ui = repl_ui();
        let mut state = test_state();
        define(&mut ui, &mut state, "ch*oose n:int", &["[pick show] [n]"]).await;
        assert_eq!(
            ui.process_line("choose 4", &mut state).await,
            vec![Response::Output("4\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_macro_that_never_ends_is_stopped() {
        let mut ui = repl_ui();
        let mut state = test_state();
        define(&mut ui, &mut state, "lo*op", &["loop"]).await;
        assert_eq!(
            ui.process_line("loop", &mut state).await,
            vec![Response::Output("*** LOOP stopped after 64 lines\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    #[ignore = "usrv-50a: a session does not record that the caller proved themselves"]
    async fn proving_a_callsign_authenticates_the_session() {
        let (mut ui, auth) = make_ui_with_auth();
        auth.set_password("N7LEM", "hunter2").await.unwrap();
        let mut state = test_state();
        assert!(!state.authenticated, "a caller who has proved nothing is nobody in particular");

        let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
        let answer = prove(&challenge, "N7LEM", "hunter2");
        let said = said(&ui.process_line(&answer, &mut state).await);

        assert!(said.starts_with("SRP OK "), "{said:?}");
        assert!(state.authenticated, "an SRP proof proves the callsign");
        assert!(!state.sysop, "proving who you are grants nothing on its own");
    }

    #[tokio::test]
    #[ignore = "usrv-50a: a session does not record that the caller proved themselves"]
    async fn a_failed_proof_authenticates_nothing() {
        let (mut ui, auth) = make_ui_with_auth();
        auth.set_password("N7LEM", "hunter2").await.unwrap();
        let mut state = test_state();

        let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
        let answer = prove(&challenge, "N7LEM", "hunter3");
        assert_eq!(said(&ui.process_line(&answer, &mut state).await), "SRP FAIL\n");
        assert!(!state.authenticated);
    }
}
