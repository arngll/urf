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
//! This is the same pattern as [`bbs::TextUi`](crate::apps::bbs::TextUi).

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use tokio::sync::broadcast;

pub use crate::apps::session::mode::line::Response;
use crate::apps::session::mode::line::{Aside, Collected, LineUi};
use crate::apps::session::{Proven, State};
use crate::core::monitor::MonitorFrame;
use crate::core::transport::Connector;

// ── TextUi ───────────────────────────────────────────────────────

/// The text UI's own commands: HELP and ?, which need the whole stack,
/// and PASSWORD, which changes the UI's state.
const OWN: &str = include_str!("definitions/ui.kdl");

/// The text UI's own definitions, parsed once for the binary.
fn own_definitions() -> &'static crate::apps::command::definitions::Definitions {
    static PARSED: LazyLock<crate::apps::command::definitions::Definitions> = LazyLock::new(|| {
        crate::apps::command::definitions::Definitions::parse(OWN)
            .expect("the text UI's definitions are checked by their test")
    });
    &PARSED
}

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
pub struct TextUi {
    auth: crate::apps::auth::AuthService,
    sysop: super::sysop_commands::SysopHandles,
    stack: super::command::CommandStack,
    own: crate::apps::command::definitions::Definitions,
    collect: Option<crate::identity::Token>,
    greeting: Option<String>,
    monitor: broadcast::Sender<MonitorFrame>,
    connector: Arc<dyn Connector>,
    /// The monitor subscription, held while the session's LISTEN
    /// names any port.
    heard: Option<broadcast::Receiver<MonitorFrame>>,
}

impl TextUi {
    /// Create a new text UI with decomposed handles and a command stack.
    pub(crate) fn new(
        auth: crate::apps::auth::AuthService,
        sysop: super::sysop_commands::SysopHandles,
        stack: super::command::CommandStack,
        greeting: Option<String>,
        monitor: broadcast::Sender<MonitorFrame>,
        connector: Arc<dyn Connector>,
    ) -> Self {
        Self {
            auth,
            sysop,
            own: own_definitions().clone(),
            stack,
            collect: None,
            greeting,
            monitor,
            connector,
            heard: None,
        }
    }

    /// Parse and dispatch a single command line.
    ///
    /// Returns a vec of responses for the mode to send to IO.
    /// Session-local commands (LISTEN, PACLEN, IDLETIME) modify
    /// `session` state directly.
    pub async fn process_line(&mut self, line: &str, session: &mut State) -> Vec<Response> {
        if self.stack.defining() {
            return self.stack.dispatch(line, session).await;
        }
        self.dispatch_normal(line, session).await
    }

    pub async fn proving(
        &mut self,
        line: &str,
        session: &mut State,
        token: crate::identity::Token,
    ) -> Vec<Response> {
        self.verify_proof(line, session, token).await
    }

    pub fn defining(
        &mut self,
        definition: &mut crate::apps::command::macros::Definition,
        line: &str,
    ) -> Collected {
        use crate::apps::command::macros::Step;
        match definition.line(line, &self.stack) {
            Ok(Step::More) => Collected::More,
            Ok(Step::Done(defined)) => {
                let name = defined.verb.name.clone();
                let said = match self.stack.define(*defined) {
                    Ok(()) => format!("{name} defined\n"),
                    Err(e) => format!("*** {e}\n"),
                };
                Collected::Done(vec![Response::Output(said)])
            }
            Err(e) => Collected::Said(vec![Response::Output(format!("{e}\n"))]),
        }
    }

    /// Dispatch a line in normal mode.
    async fn dispatch_normal(&mut self, line: &str, session: &mut State) -> Vec<Response> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Vec::new();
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
                    return vec![Response::Output(format!("{shown}\n"))];
                }
            },
            Err(crate::apps::command::definitions::Diagnostic::Unknown(_)) => {}
            Err(shown) => return vec![Response::Output(format!("{shown}\n"))],
        }

        // Dispatch through the composable command stack.
        self.stack.dispatch(trimmed, session).await
    }

    /// Format dynamic categorized help from all parsers in the stack.
    fn format_help(&self) -> Vec<Response> {
        let mut entries = self.own.help();
        entries.extend(self.stack.help_entries());
        let text = super::command::format_help(&entries);
        vec![Response::Output(text)]
    }

    fn format_names(&self) -> Vec<Response> {
        let mut names = self.stack.names();
        names.extend(
            self.own.commands().iter().filter(|c| c.bind != "names").map(|c| c.name.clone()),
        );
        vec![Response::Output(super::command::format_names(names))]
    }

    /// Handle the PASSWORD command (the caller proves who they are).
    async fn handle_password(&mut self, session: &State) -> Vec<Response> {
        use crate::types::crypto::srp;
        match self.auth.srp_challenge(session.id.operator()).await {
            Some(challenge) => {
                let line = format!(
                    "SRP {} {}\n",
                    srp::to_hex(&challenge.salt),
                    srp::to_hex(&challenge.b_pub)
                );
                self.collect = Some(challenge.token);
                vec![Response::Output(line)]
            }
            None => {
                vec![Response::Output(format!("{} has nothing to prove with\n", session.id))]
            }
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
            return vec![Response::Output("SRP FAIL\n".into())];
        };
        let mut said =
            vec![Response::Output(format!("SRP OK {}\n", srp::to_hex(&proven.server_proof)))];
        let sysop = self.auth.is_sysop(session.id.operator()).await;
        session.proven = if sysop { Proven::Sysop } else { Proven::Callsign };
        if sysop {
            let sysop = super::definitions_parser::DefinitionsParser::<
                super::sysop_commands::SysopCommands,
            >::new(
                super::sysop_commands::definitions().clone(), self.sysop.clone()
            )
            .expect("sysop.kdl binds SysopCommands");
            self.stack.push_front(Box::new(sysop));
            said.push(Response::Output("Ok\n".into()));
        }
        said
    }

    /// A heard frame as LISTEN shows it, when it was heard on a port
    /// the session listens to.
    fn listened(connector: &dyn Connector, frame: &MonitorFrame, state: &State) -> Option<String> {
        let num = crate::core::transport::numbered(&connector.ports(), &frame.port)?;
        let port = u8::try_from(num.get()).ok()?;
        if !state.listen.contains(port) {
            return None;
        }
        let decoded = crate::core::monitor::decode_frame(
            &frame.raw,
            &frame.port,
            frame.direction,
            frame.timestamp,
        )?;
        Some(format!("{}\n", decoded.full_text))
    }
}

#[async_trait]
impl LineUi for TextUi {
    type Collect = crate::identity::Token;

    fn stack(&self) -> &super::command::CommandStack {
        &self.stack
    }

    fn greeting(&mut self) -> Option<String> {
        self.greeting.take()
    }

    fn prompt(&self, state: &State) -> String {
        state.prompt()
    }

    async fn process_line(&mut self, line: &str, state: &mut State) -> Vec<Response> {
        TextUi::process_line(self, line, state).await
    }

    fn to_collect(&mut self) -> Option<Self::Collect> {
        self.collect.take()
    }

    fn begin(&self, _token: &Self::Collect) -> Vec<Response> {
        Vec::new()
    }

    async fn collected(
        &mut self,
        token: &mut Self::Collect,
        line: &str,
        state: &mut State,
    ) -> Collected {
        Collected::Done(self.proving(line, state, *token).await)
    }

    async fn aside(&mut self, state: &State) -> Aside {
        if state.listen.is_empty() {
            self.heard = None;
            return std::future::pending().await;
        }
        let heard = self.heard.get_or_insert_with(|| self.monitor.subscribe());
        loop {
            match heard.recv().await {
                Ok(frame) => {
                    if let Some(text) = Self::listened(&*self.connector, &frame, state) {
                        return Aside::Say(text);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    self.heard = None;
                    return std::future::pending().await;
                }
            }
        }
    }
}

// ── Tests ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::definitions::{Diagnostic, Invocation, Value, ValueType};
    use crate::apps::command::eval::{Bound, Commands, Control, Evaluated, Reads, Signature};
    use crate::apps::session::Proven;
    use crate::apps::session::mode::Next;
    use crate::test_util::who;
    use async_trait::async_trait;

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
        let connector = shared.connector.clone();

        use super::super::command::CommandStack;
        use super::super::definitions_parser::DefinitionsParser;
        use super::super::node_commands::{NodeCommands, NodeHandles};
        use super::super::service_commands::{CmsCommands, WpCommands, WpHandles};
        use super::super::station_commands::{StationCommands, StationHandles};
        use crate::apps::command::definitions::Definitions;
        let node = DefinitionsParser::<NodeCommands>::new(
            Definitions::parse(super::super::node_commands::DEFINITIONS).unwrap(),
            NodeHandles {
                connector: shared.connector.clone(),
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
            WpHandles { wp: shared.wp.clone() },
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
            shared.auth.clone(),
            super::super::sysop_commands::SysopHandles {
                config: shared.config,
                sessions: shared.sessions.view(),
                hadr: shared.hadr.clone(),
                monitor_tx: monitor_tx.clone(),
                forward: None,
                capture: Default::default(),
            },
            stack,
            None,
            monitor_tx,
            connector,
        );
        (ui, shared.auth.clone())
    }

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
        assert_eq!(responses.len(), 1);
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
            vec![Response::Output("*** Usage: H[ELP]\n".into())]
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
            vec![Response::Output(format!("noded {}\n", env!("CARGO_PKG_VERSION")))]
        );
    }

    #[tokio::test]
    async fn unknown_command_shows_error() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("XYZZY", &mut state).await;
        assert_eq!(responses.len(), 1);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown command")));
    }

    #[tokio::test]
    async fn chat_unknown_when_not_configured() {
        // When chat is not configured, the ChatParser is not in the
        // stack, so CHAT is an unknown command.
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("CHAT", &mut state).await;
        assert_eq!(responses.len(), 1);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown")));
    }

    #[tokio::test]
    async fn bbs_unknown_when_not_configured() {
        // When mail/BBS is not configured, the MailParser is not in
        // the stack, so BBS is an unknown command.
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("BBS", &mut state).await;
        assert_eq!(responses.len(), 1);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown")));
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
        auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
        auth.grant(&who("N7LEM"), crate::identity::Role::Sysop).await.unwrap();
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
        auth.grant(&who("N7LEM"), crate::identity::Role::Sysop).await.unwrap();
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

    #[tokio::test]
    async fn ports_returns_output() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("PORTS", &mut state).await;
        assert_eq!(responses.len(), 1);
        assert!(matches!(&responses[0], Response::Output(_)));
    }

    #[tokio::test]
    async fn paclen_show() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("PACLEN", &mut state).await;
        assert_eq!(responses.len(), 1);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Paclen")));
    }

    #[tokio::test]
    async fn paclen_set() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("PACLEN 128", &mut state).await;
        assert_eq!(responses.len(), 1);
        assert!(matches!(&responses[0], Response::Output(_)));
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
        let usage =
            vec![Response::Output(format!("*** Usage: {}\n", super::super::connect::USAGE))];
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
                "*** CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)\n"
                    .into()
            )]
        );
        assert_eq!(
            ui.process_line("C 20436510011", &mut state).await,
            vec![
                Response::Output(
                    "*** CONNECT: 20436510011 is not a port (1-65535) or an X.121 address (10 digits)\n"
                        .into()
                )
            ]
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
        assert_eq!(
            ui.process_line("sweep", &mut state).await,
            vec![Response::Output("1\n".into())]
        );
        assert_eq!(
            ui.process_line("sw /n=5", &mut state).await,
            vec![Response::Output("5\n".into())]
        );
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
        assert_eq!(
            ui.process_line("flip", &mut state).await,
            vec![Response::Output("no\n".into())]
        );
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
        assert_eq!(
            ui.process_line("choose 4", &mut state).await,
            vec![Response::Output("4\n".into())]
        );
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
            vec![
                Response::Output("1\n".into()),
                Response::Output("*** Unknown command: ZZ\n".into())
            ]
        );
    }

    #[tokio::test]
    async fn proving_a_callsign_authenticates_the_session() {
        let (mut ui, auth) = make_ui_with_auth();
        auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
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
        auth.set_password(&who("N7LEM"), "hunter2").await.unwrap();
        let mut state = test_state();

        let challenge = said(&ui.process_line("PASSWORD", &mut state).await);
        let answer = prove(&challenge, "N7LEM", "hunter3");
        assert_eq!(said(&answered(&mut ui, &answer, &mut state).await), "SRP FAIL\n");
        assert!(!state.proven.authenticated());
    }
}
