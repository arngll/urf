// SPDX-License-Identifier: MIT

//! BBS — Model-View-Controller architecture.
//!
//! - **Model**: message and profile stores (`message_store::Handle`,
//!   `profile::Handle`).
//! - **Controller**: [`Bbs`] — per-session state, store handles,
//!   methods that take parsed/validated arguments and return structured
//!   data.
//! - **View**: [`TextUi`] — interactive REPL: the FBB command set as
//!   definitions on a command stack, each an operation over the
//!   controller, and text rendering.
//!
//! Design: [bbs-mvc](/docs/design/bbs-mvc.md),
//! [command-definitions](/docs/design/command-definitions.md)

pub(crate) mod commands;
pub(crate) mod controller;
mod format;
pub(crate) mod mode;

pub use controller::{Bbs, KillResult, MessageContent, Read, SendResult};

use std::sync::{Arc, Mutex, MutexGuard};

use crate::apps::command::definitions::{Definitions, Diagnostic, Invocation};
use crate::apps::command::eval::{Bound, Signature};
use crate::apps::node::definitions_parser::DefinitionsParser;
use crate::apps::node::{CommandStack, Response};
use crate::apps::session::mode::Next;
use crate::mail::fbb::sid::Offer;
use crate::types::message;
use commands::BbsCommands;

/// Maximum total body size for user-composed messages (1 MiB).
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// The FBB command set the stack answers to.
const BBS: &str = include_str!("definitions/bbs.kdl");

/// The BBS's own list: HELP, which needs the whole stack.
const OWN: &str = include_str!("definitions/ui.kdl");

/// What the BBS text UI does itself, bound from `definitions/ui.kdl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BbsUiCommands {
    Help,
}

impl Bound for BbsUiCommands {
    const NAME: &'static str = "BbsUiCommands";

    fn signatures() -> &'static [Signature] {
        &[Signature { operation: "help", params: &[], quals: &[] }]
    }

    fn bind(operation: &str, _bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "help" => Ok(Self::Help),
            other => Err(Diagnostic::Unknown(other.to_owned())),
        }
    }
}

/// BBS session states for multi-line input (send flow).
#[derive(Debug, PartialEq)]
enum State {
    /// Waiting for a command.
    Command,
    /// Prompted for subject line after S/SB/SP command.
    GettingSubject { msg_type: message::Type, to: String, at: String },
    /// Between `def name` and its `end`.
    Defining(Box<crate::apps::command::macros::Definition>),
    /// Collecting body lines until /EX or Ctrl-Z.
    GettingBody {
        msg_type: message::Type,
        to: String,
        at: String,
        subject: String,
        lines: Vec<String>,
        total_bytes: usize,
    },
}

/// Interactive text UI for BBS sessions.
///
/// Owns a [`Bbs`] controller, shared with the operations on its
/// command stack.  Reads its own commands first, then the stack.
pub struct TextUi {
    bbs: Arc<Mutex<Bbs>>,
    own: Definitions,
    stack: CommandStack,
    macros: Arc<Mutex<crate::apps::command::macros::Macros>>,
    state: State,
    caller: Caller,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    ForwardingPartner(Offer),
    User,
}

impl Caller {
    pub fn offer(self) -> Offer {
        match self {
            Caller::ForwardingPartner(offer) => offer,
            Caller::User => Offer::to(None),
        }
    }
}

impl TextUi {
    pub fn new(bbs: Bbs, caller: Caller) -> Self {
        let bbs = Arc::new(Mutex::new(bbs));
        let definitions =
            Definitions::parse(BBS).expect("the BBS definitions are checked by their test");
        let parser = DefinitionsParser::<BbsCommands>::new(definitions, bbs.clone())
            .expect("the BBS definitions are held to BbsCommands by their test");
        let macros = Arc::new(Mutex::new(crate::apps::command::macros::Macros::default()));
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        stack.push_front(Box::new(crate::apps::node::macro_parser::MacroParser::new(
            macros.clone(),
        )));
        let own =
            Definitions::parse(OWN).expect("the BBS's own definitions are checked by their test");
        Self { bbs, own, stack, macros, state: State::Command, caller }
    }

    fn bbs(&self) -> MutexGuard<'_, Bbs> {
        self.bbs.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn offer(&self) -> Offer {
        self.caller.offer()
    }

    /// The callsign of the logged-in user.
    pub fn call(&self) -> String {
        self.bbs().call().to_owned()
    }

    /// Generate the BBS prompt string: for a forwarding partner a line
    /// ending in `>`, which a LinBPQ forwarding partner waits for
    /// before proposing.
    pub fn prompt(&self) -> String {
        match self.caller {
            Caller::ForwardingPartner(_) => format!("{} BBS>\n", self.bbs().call()),
            Caller::User => format!("{} BBS> ", self.bbs().call()),
        }
    }

    /// Generate a welcome message for the user.
    ///
    /// Includes our SID line first, so the remote can detect that we
    /// support FBB forwarding and optionally respond with its own SID
    /// to trigger forwarding mode.
    pub fn welcome(&self) -> String {
        let sid = self.caller.offer().sid.line();
        let bbs = self.bbs();
        let total = bbs.message_count().unwrap_or(0);
        let new_count = bbs.count_new().unwrap_or(0);
        let sysop = if bbs.is_sysop() { " [Sysop]" } else { "" };
        let messages = if total == 1 { "message" } else { "messages" };
        format!(
            "{sid}\nWelcome to the BBS, {}{sysop}.\n{total} {messages}, {new_count} new for you.\n",
            bbs.call(),
        )
    }

    /// Process one line of input. Returns a Vec of responses.
    pub async fn process_line(
        &mut self,
        line: &str,
        session: &mut crate::apps::session::State,
    ) -> Vec<Response> {
        match &self.state {
            State::Command => self.process_command(line, session).await,
            State::GettingSubject { .. } => self.process_subject(line),
            State::GettingBody { .. } => self.process_body_line(line).await,
            State::Defining(_) => self.process_definition_line(line),
        }
    }

    async fn process_command(
        &mut self,
        line: &str,
        session: &mut crate::apps::session::State,
    ) -> Vec<Response> {
        let line = line.trim();
        if line.is_empty() {
            return vec![Response::Prompt];
        }
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        if word.eq_ignore_ascii_case("def") {
            return match crate::apps::command::macros::Definition::start(rest) {
                Ok(definition) => {
                    let name = definition.name().to_owned();
                    self.state = State::Defining(Box::new(definition));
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
        if line.eq_ignore_ascii_case("/b") || line.eq_ignore_ascii_case("/bye") {
            return vec![Response::Transition(Next::Node)];
        }
        match self.own.resolve(line) {
            Ok(bound) => match BbsUiCommands::bind(&bound.verb.bind, &bound) {
                Ok(BbsUiCommands::Help) => self.help(),
                Err(shown) => vec![Response::Output(format!("{shown}\n")), Response::Prompt],
            },
            Err(Diagnostic::Unknown(_)) => {
                let mut responses = self.stack.dispatch(line, session).await;
                let composition = self.bbs().take_composition();
                if let Some(composition) = composition {
                    self.state = match composition.subject {
                        Some(subject) => State::GettingBody {
                            msg_type: composition.kind,
                            to: composition.to,
                            at: composition.at,
                            subject,
                            lines: Vec::new(),
                            total_bytes: 0,
                        },
                        None => State::GettingSubject {
                            msg_type: composition.kind,
                            to: composition.to,
                            at: composition.at,
                        },
                    };
                    responses.retain(|r| *r != Response::Prompt);
                    if matches!(self.state, State::GettingBody { .. }) {
                        responses.push(Response::Output(
                            "Enter message body. /EX to send, /ABORT to cancel.\n".into(),
                        ));
                    }
                }
                responses
            }
            Err(shown) => vec![Response::Output(format!("{shown}\n")), Response::Prompt],
        }
    }

    /// A line between `def` and `end`: read now against the stack.
    fn process_definition_line(&mut self, line: &str) -> Vec<Response> {
        use crate::apps::command::macros::Step;
        let State::Defining(mut definition) = std::mem::replace(&mut self.state, State::Command)
        else {
            unreachable!("only called while defining")
        };
        match definition.line(line, &self.stack) {
            Ok(Step::More) => {
                self.state = State::Defining(definition);
                vec![]
            }
            Ok(Step::Done(defined)) => {
                let name = defined.verb.name.clone();
                match self.macros.lock().unwrap_or_else(|e| e.into_inner()).define(*defined) {
                    Ok(()) => vec![Response::Output(format!("{name} defined\n")), Response::Prompt],
                    Err(e) => vec![Response::Output(format!("*** {e}\n")), Response::Prompt],
                }
            }
            Err(e) => {
                self.state = State::Defining(definition);
                vec![Response::Output(format!("{e}\n"))]
            }
        }
    }

    fn help(&self) -> Vec<Response> {
        let mut entries = self.own.help();
        entries.extend(self.stack.help_entries());
        vec![Response::Output(crate::apps::node::command::format_help(&entries)), Response::Prompt]
    }

    fn process_subject(&mut self, line: &str) -> Vec<Response> {
        let subject = line.trim().to_string();
        if subject.is_empty() {
            return vec![Response::Output("Subject cannot be empty\n".into())];
        }

        let (msg_type, to, at) = match std::mem::replace(&mut self.state, State::Command) {
            State::GettingSubject { msg_type, to, at } => (msg_type, to, at),
            _ => unreachable!(),
        };

        self.state =
            State::GettingBody { msg_type, to, at, subject, lines: Vec::new(), total_bytes: 0 };

        vec![Response::Output("Enter message body. /EX to send, /ABORT to cancel.\n".into())]
    }

    async fn process_body_line(&mut self, line: &str) -> Vec<Response> {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();

        // /EX or Ctrl-Z (0x1A) to send
        if upper == "/EX" || trimmed == "\x1A" {
            let (msg_type, to, at, subject, lines) =
                match std::mem::replace(&mut self.state, State::Command) {
                    State::GettingBody { msg_type, to, at, subject, lines, .. } => {
                        (msg_type, to, at, subject, lines)
                    }
                    _ => unreachable!(),
                };

            let body = lines.join("\n");
            let (stored, forward) = {
                let mut bbs = self.bbs();
                (bbs.store(msg_type, &to, &at, &subject, &body), bbs.forward())
            };
            return match stored {
                Ok(result) => {
                    if let Err(e) = forward.route_pending().await {
                        log::warn!("BBS: message stored but the forward task did not answer: {e}");
                    }
                    vec![Response::Output(format::format_send_result(&result)), Response::Prompt]
                }
                Err(e) => {
                    log::error!("BBS send error: {e}");
                    vec![
                        Response::Output("*** System error, please try again.\n".into()),
                        Response::Prompt,
                    ]
                }
            };
        }

        // /ABORT to cancel
        if upper == "/ABORT" {
            self.state = State::Command;
            return vec![Response::Output("Message aborted.\n".into()), Response::Prompt];
        }

        // Append line to body, enforcing size limit.
        if let State::GettingBody { ref mut lines, ref mut total_bytes, .. } = self.state {
            let new_total = *total_bytes + line.len() + 1; // +1 for newline
            if new_total > MAX_BODY_BYTES {
                self.state = State::Command;
                return vec![
                    Response::Output("Message too large — aborted.\n".into()),
                    Response::Prompt,
                ];
            }
            *total_bytes = new_total;
            lines.push(line.to_string());
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::mail::BbsConfig;
    use crate::store::{message as message_store, profile, wp};

    use super::*;

    fn make_bbs_config() -> BbsConfig {
        BbsConfig {
            data_dir: std::path::PathBuf::from(":memory:"),
            otp_keyphrase: None,
            filter_config: Default::default(),
            session_timeout: std::time::Duration::from_secs(1800),
            sysop: Default::default(),
        }
    }

    fn make_identity() -> std::sync::Arc<dyn crate::identity::Identity> {
        std::sync::Arc::new(
            crate::identity::Local::new(crate::identity::store::Handle::in_memory()).unwrap(),
        )
    }

    fn make_text_ui() -> TextUi {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let bbs = Bbs::new(
            "N7LEM",
            false,
            make_identity(),
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            make_bbs_config(),
        );
        TextUi::new(bbs, Caller::User)
    }

    fn make_sysop_ui() -> TextUi {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let bbs = Bbs::new(
            "N7LEM",
            true,
            make_identity(),
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            make_bbs_config(),
        );
        TextUi::new(bbs, Caller::User)
    }

    async fn say(ui: &mut TextUi, line: &str) -> Vec<Response> {
        let id = crate::types::station::Id::parse("N7LEM").unwrap();
        let mut session = crate::apps::session::State::new(
            id.clone(),
            crate::apps::session::Proven::nothing(),
            id,
        );
        ui.process_line(line, &mut session).await
    }

    fn said(text: &str) -> Vec<Response> {
        vec![Response::Output(text.to_owned()), Response::Prompt]
    }

    async fn compose(ui: &mut TextUi, to: &str, subject: &str, body: &str) {
        say(ui, &format!("S {to}")).await;
        say(ui, subject).await;
        say(ui, body).await;
        let sent = say(ui, "/EX").await;
        assert!(
            matches!(&sent[..], [Response::Output(text), Response::Prompt] if text.contains("saved")),
            "{sent:?}"
        );
    }

    #[test]
    fn the_definitions_name_the_fbb_set_with_its_abbreviations() {
        let bbs = Definitions::parse(BBS).unwrap();
        let names: Vec<&str> = bbs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "BYE",
                "QUIT",
                "NODE",
                "CHAT",
                "VERSION",
                "SEND",
                "REPLY",
                "COPY",
                "READ",
                "KILL",
                "LIST",
                "LC",
                "ALL",
                "NEW",
                "MINE",
                "LAST",
                "OLDER",
                "SINCE",
                "DATE",
                "FROM",
                "TO",
                "AT",
                "PERSONAL",
                "TRAFFIC",
                "STATUS",
                "BULLETINS",
                "AND",
                "OR",
                "NOT",
                "NAME",
                "HOMEBBS",
                "QTH",
                "ZIP",
                "PASSWORD",
                "PROFILE",
                "INFO",
                "DD",
                "DDU"
            ]
        );
        assert_eq!(bbs.abbrev("lm"), Some("list [mine]"));
        assert_eq!(bbs.abbrev("LN"), Some("list [status N]"));
        assert_eq!(
            bbs.command("l").unwrap().usage(),
            "L[IST] [which] [/R[EVERSE]] [/L[AST]=int] [/TO=callsign] [/F[ROM]=callsign] \
             [/A[T]=word] [/P[ERSONAL]] [/B[ULLETIN]=word] [/T[RAFFIC]]"
        );
        assert_eq!(bbs.abbrev("lb"), Some("list /bulletin"));
        assert_eq!(bbs.abbrev("l>"), Some("list /to"));
        assert_eq!(bbs.abbrev("lt"), Some("list /traffic"));
        assert_eq!(bbs.abbrev("sr"), Some("reply"));
        assert_eq!(bbs.abbrev("sc"), Some("copy"));
        assert_eq!(bbs.abbrev("rm"), Some("read [and [mine] [status N]]"));
        assert_eq!(bbs.abbrev("km"), Some("kill [and [mine] [status Y]]"));
        assert_eq!(bbs.abbrev("ln"), Some("list [status N]"));
        assert_eq!(bbs.command("r").unwrap().usage(), "R[EAD] which");
        assert_eq!(bbs.command("and").unwrap().usage(), "AND a b");
        assert_eq!(bbs.command("older").unwrap().usage(), "OLDER days");
        assert_eq!(bbs.command("pa").unwrap().usage(), "PA[SSWORD] password");
        assert_eq!(bbs.command("dd").unwrap().name, "DD");
        assert_eq!(bbs.command("ddu").unwrap().name, "DDU");
        let own = Definitions::parse(OWN).unwrap();
        let names: Vec<&str> = own.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["HELP"]);
        assert_eq!(own.binds(), Some("BbsUiCommands"));
        assert_eq!(own.aligned_with(BbsUiCommands::signatures()), Ok(()));
        assert_eq!(own.abbrev("?"), Some("help"));
        assert_eq!(bbs.abbrev("sp"), Some("send /personal"));
        assert_eq!(bbs.abbrev("SB"), Some("send /bulletin"));
        assert_eq!(bbs.abbrev("ST"), Some("send /traffic"));
        assert_eq!(
            bbs.command("s").unwrap().usage(),
            "S[END] to [route] [/P[ERSONAL]] [/B[ULLETIN]] [/T[RAFFIC]]"
        );
    }

    #[tokio::test]
    async fn empty_input_gives_prompt() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "").await, vec![Response::Prompt]);
    }

    #[tokio::test]
    async fn bye_and_quit_disconnect() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "B").await, vec![Response::Disconnect]);
        assert_eq!(say(&mut ui, "BYE").await, vec![Response::Disconnect]);
        assert_eq!(say(&mut ui, "quit").await, vec![Response::Disconnect]);
        assert_eq!(say(&mut ui, "q").await, said("QTH is not set\n"));
    }

    #[tokio::test]
    async fn slash_b_returns_to_node() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "/B").await, vec![Response::Transition(Next::Node)]);
        assert_eq!(say(&mut ui, "/bye").await, vec![Response::Transition(Next::Node)]);
    }

    #[tokio::test]
    async fn help_lists_the_definitions_and_the_abbreviations() {
        let mut ui = make_text_ui();
        let help = say(&mut ui, "H").await;
        let [Response::Output(text), Response::Prompt] = &help[..] else { panic!("{help:?}") };
        assert!(text.contains("Mail:\n"), "{text}");
        assert!(text.contains("  S[END]"), "{text}");
        assert!(text.contains("  R[EAD]"), "{text}");
        assert!(text.contains("  L[IST]"), "{text}");
        assert!(text.contains("  N[AME]"), "{text}");
        assert!(text.contains("Abbreviations:\n"), "{text}");
        assert!(text.contains("  LM "), "{text}");
        assert!(text.contains("  SP "), "{text}");
        assert_eq!(say(&mut ui, "?").await, help);
        assert_eq!(say(&mut ui, "help").await, help);
    }

    #[tokio::test]
    async fn send_personal_flow() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "S VK2DOT").await, vec![Response::Output("Subject:\n".into())]);
        assert_eq!(
            ui.state,
            State::GettingSubject {
                msg_type: message::Type::Personal,
                to: "VK2DOT".into(),
                at: "".into(),
            }
        );
        assert_eq!(
            say(&mut ui, "Hello there").await,
            vec![Response::Output("Enter message body. /EX to send, /ABORT to cancel.\n".into())]
        );
        match &ui.state {
            State::GettingBody { subject, .. } => assert_eq!(subject, "Hello there"),
            _ => panic!("expected GettingBody"),
        }
        assert!(say(&mut ui, "Line 1").await.is_empty());
        assert!(say(&mut ui, "Line 2").await.is_empty());
        let sent = say(&mut ui, "/EX").await;
        assert!(
            matches!(&sent[..], [Response::Output(text), Response::Prompt] if text.contains("saved")),
            "{sent:?}"
        );
        assert_eq!(ui.state, State::Command);
    }

    #[tokio::test]
    async fn the_send_abbreviations_choose_the_kind_and_the_route_follows_at() {
        let mut ui = make_text_ui();
        say(&mut ui, "SB WX @ NOAM").await;
        assert_eq!(
            ui.state,
            State::GettingSubject {
                msg_type: message::Type::Bulletin,
                to: "WX".into(),
                at: "NOAM".into(),
            }
        );
        let mut ui = make_text_ui();
        say(&mut ui, "st w1aw @noam").await;
        assert_eq!(
            ui.state,
            State::GettingSubject {
                msg_type: message::Type::Traffic,
                to: "W1AW".into(),
                at: "NOAM".into(),
            }
        );
        let mut ui = make_text_ui();
        say(&mut ui, "SP VK2DOT").await;
        assert!(matches!(
            ui.state,
            State::GettingSubject { msg_type: message::Type::Personal, .. }
        ));
        let mut ui = make_text_ui();
        say(&mut ui, "send /bulletin WX").await;
        assert!(matches!(
            ui.state,
            State::GettingSubject { msg_type: message::Type::Bulletin, .. }
        ));
    }

    #[tokio::test]
    async fn send_without_a_station_or_with_a_route_not_after_at_is_usage() {
        let usage = said("*** Usage: S[END] to [route] [/P[ERSONAL]] [/B[ULLETIN]] [/T[RAFFIC]]\n");
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "S").await, usage);
        assert_eq!(say(&mut ui, "S VK2DOT NOAM").await, usage);
        assert_eq!(
            say(&mut ui, "S /bulletin /traffic VK2DOT").await,
            said("*** SEND: only one of /PERSONAL, /BULLETIN, /TRAFFIC\n")
        );
        assert_eq!(ui.state, State::Command);
    }

    #[tokio::test]
    async fn send_abort() {
        let mut ui = make_text_ui();
        say(&mut ui, "S VK2DOT").await;
        say(&mut ui, "Subject").await;
        say(&mut ui, "Some text").await;
        assert_eq!(say(&mut ui, "/ABORT").await, said("Message aborted.\n"));
        assert_eq!(ui.state, State::Command);
    }

    #[tokio::test]
    async fn empty_subject_rejected() {
        let mut ui = make_text_ui();
        say(&mut ui, "S VK2DOT").await;
        assert_eq!(
            say(&mut ui, "").await,
            vec![Response::Output("Subject cannot be empty\n".into())]
        );
        assert!(matches!(ui.state, State::GettingSubject { .. }));
    }

    #[tokio::test]
    async fn read_and_kill_by_selection() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "R 42").await, said("Message not found.\n"));
        assert_eq!(say(&mut ui, "R").await, said("*** Usage: R[EAD] which\n"));
        assert_eq!(
            say(&mut ui, "R x").await,
            said("*** READ: which takes a message list, not \"x\"\n")
        );
        compose(&mut ui, "N7LEM", "Test subject", "Test body").await;
        let read = say(&mut ui, "R 1").await;
        let [Response::Output(text), Response::Prompt] = &read[..] else { panic!("{read:?}") };
        assert!(text.contains("Test subject") && text.contains("Test body"), "{text}");
        let killed = say(&mut ui, "K 1").await;
        assert!(
            matches!(&killed[..], [Response::Output(text), Response::Prompt] if text.contains("killed")),
            "{killed:?}"
        );
        assert_eq!(say(&mut ui, "k").await, said("*** Usage: K[ILL] which\n"));
        compose(&mut ui, "N7LEM", "Second", "body").await;
        compose(&mut ui, "N7LEM", "Third", "body").await;
        let both = say(&mut ui, "r [list [mine]]").await;
        let [Response::Output(text), Response::Prompt] = &both[..] else { panic!("{both:?}") };
        assert!(text.contains("Second") && text.contains("Third"), "{text}");
        let killed = say(&mut ui, "k [mine]").await;
        let [Response::Output(text), Response::Prompt] = &killed[..] else { panic!("{killed:?}") };
        assert_eq!(text, "Message 2 killed.\nMessage 3 killed.\n");
        assert_eq!(say(&mut ui, "k [mine]").await, said("No messages.\n"));
    }

    #[tokio::test]
    async fn a_listing_lines_its_columns_up_under_the_header() {
        let mut ui = make_text_ui();
        compose(&mut ui, "VK2DOT", "Test", "body").await;
        compose(&mut ui, "KZ2X", "Another", "body").await;
        assert_eq!(
            say(&mut ui, "L 1-2").await,
            said(concat!(
                "   ID Typ Stat From       To         Subject\n",
                "    1 P   N    N7LEM      VK2DOT     Test\n",
                "    2 P   N    N7LEM      KZ2X       Another\n",
            ))
        );
    }

    #[tokio::test]
    async fn date_is_today_or_so_many_days_from_it_and_a_selection_takes_it() {
        let mut ui = make_text_ui();
        let today = jiff::Zoned::now().date();
        use jiff::ToSpan;
        let shown = |date: jiff::civil::Date| said(&format!("{}\n", date.strftime("%Y%m%d")));
        assert_eq!(say(&mut ui, "date").await, shown(today));
        assert_eq!(say(&mut ui, "date -7").await, shown(today.checked_sub(7.days()).unwrap()));
        assert_eq!(say(&mut ui, "date 2").await, shown(today.checked_add(2.days()).unwrap()));

        compose(&mut ui, "VK2DOT", "Test", "body").await;
        assert_eq!(say(&mut ui, "l [since [date -1]]").await, say(&mut ui, "l [all]").await);
        assert_eq!(say(&mut ui, "l [since [date 1]]").await, said("No messages.\n"));
    }

    #[tokio::test]
    async fn list_commands() {
        let mut ui = make_text_ui();
        let empty = say(&mut ui, "L").await;
        assert!(
            matches!(&empty[..], [Response::Output(text), Response::Prompt] if text.contains("No messages")),
            "{empty:?}"
        );
        compose(&mut ui, "VK2DOT", "Test", "body").await;
        let listed = say(&mut ui, "L").await;
        let [Response::Output(text), Response::Prompt] = &listed[..] else { panic!("{listed:?}") };
        assert!(text.contains("ID") && text.contains("Test"), "{text}");
        assert_eq!(say(&mut ui, "L 1").await, listed);
        assert_eq!(say(&mut ui, "l [last 1]").await, listed);
        assert_eq!(say(&mut ui, "l [from n7lem]").await, listed);
        assert_eq!(say(&mut ui, "l [mine]").await, said("No messages.\n"));
        assert_eq!(say(&mut ui, "L 5").await, said("No messages.\n"));
        for line in [
            "LM",
            "LN",
            "LB",
            "LB WX",
            "L> VK2DOT",
            "L< N7LEM",
            "L@ NOAM",
            "LT",
            "LP",
            "LL 3",
            "LY",
            "LF",
            "l [and [mine] [older 30]]",
            "l [not [bulletins]]",
        ] {
            let responses = say(&mut ui, line).await;
            assert!(
                matches!(&responses[..], [Response::Output(_), Response::Prompt]),
                "{line}: {responses:?}"
            );
        }
        assert_eq!(
            say(&mut ui, "L>").await,
            said(
                "*** Usage: L[IST] [which] [/R[EVERSE]] [/L[AST]=int] [/TO=callsign] \
                 [/F[ROM]=callsign] [/A[T]=word] [/P[ERSONAL]] [/B[ULLETIN]=word] [/T[RAFFIC]]\n"
            )
        );
        assert_eq!(
            say(&mut ui, "l x").await,
            said("*** LIST: which takes a message list, not \"x\"\n")
        );
    }

    #[tokio::test]
    async fn unknown_command() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "XYZZY").await, said("*** Unknown command: XYZZY\n"));
    }

    #[tokio::test]
    async fn a_profile_command_with_no_value_says_the_current_one() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "N").await, said("Name is not set\n"));
        assert_eq!(say(&mut ui, "Q").await, said("QTH is not set\n"));
        assert_eq!(say(&mut ui, "HO").await, said("HomeBBS is not set\n"));
        assert_eq!(say(&mut ui, "Z").await, said("ZIP is not set\n"));
        say(&mut ui, "N Dan Cross").await;
        say(&mut ui, "Q Sydney, NSW").await;
        say(&mut ui, "HO VK2DOT").await;
        say(&mut ui, "Z 2000").await;
        assert_eq!(say(&mut ui, "NAME").await, said("Name is Dan Cross\n"));
        assert_eq!(say(&mut ui, "QTH").await, said("QTH is Sydney, NSW\n"));
        assert_eq!(say(&mut ui, "HOMEBBS").await, said("HomeBBS is VK2DOT\n"));
        assert_eq!(say(&mut ui, "ZIP").await, said("ZIP is 2000\n"));
    }

    #[tokio::test]
    async fn the_profile_commands_store_what_they_are_given() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "NAME John Smith").await, said("Name updated.\n"));
        assert_eq!(say(&mut ui, "NA Test").await, said("Name updated.\n"));
        assert_eq!(say(&mut ui, "HOMEBBS vk2rza.nsw.aus.oc").await, said("HomeBBS updated.\n"));
        assert_eq!(say(&mut ui, "HO W1AW").await, said("HomeBBS updated.\n"));
        assert_eq!(say(&mut ui, "QTH New York City").await, said("QTH updated.\n"));
        assert_eq!(say(&mut ui, "ZIP 10001").await, said("ZIP updated.\n"));
        assert_eq!(say(&mut ui, "PA secret123").await, said("Password updated.\n"));
        for line in ["PR", "PROFILE"] {
            let profile = say(&mut ui, line).await;
            assert!(
                matches!(&profile[..], [Response::Output(text), Response::Prompt] if text.contains("Call:")),
                "{profile:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_password_is_the_rest_of_the_line_as_typed() {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let identity = make_identity();
        let bbs = Bbs::new(
            "N7LEM",
            false,
            identity.clone(),
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            make_bbs_config(),
        );
        let mut ui = TextUi::new(bbs, Caller::User);

        assert_eq!(
            say(&mut ui, "PASSWORD The quick fox, 2 hops!").await,
            said("Password updated.\n")
        );
        use crate::identity::Verified;
        let user = Verified::Authenticated { sysop: false };
        assert_eq!(identity.verify("N7LEM", "The quick fox, 2 hops!").await.unwrap(), user);
        assert_eq!(identity.verify("N7LEM", "The").await.unwrap(), Verified::Failed);
        assert_eq!(
            identity.verify("N7LEM", "the quick fox, 2 hops!").await.unwrap(),
            Verified::Failed
        );

        assert_eq!(say(&mut ui, "PASSWORD").await, said("*** Usage: PA[SSWORD] password\n"));
    }

    #[tokio::test]
    async fn reading_someone_elses_message_is_refused_in_words() {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let hdr = message::Header {
            id: message::Id(0),
            msg_type: message::Type::Personal,
            from: "W1AW".into(),
            to: "K1ABC".into(),
            at: String::new(),
            bid: String::new(),
            subject: "Theirs".into(),
            body_length: 6,
            created: jiff::Timestamp::UNIX_EPOCH,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        };
        messages.create_message(hdr, "secret").unwrap();
        let bbs = Bbs::new(
            "N7LEM",
            false,
            make_identity(),
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            make_bbs_config(),
        );
        let mut ui = TextUi::new(bbs, Caller::User);

        assert_eq!(say(&mut ui, "R 1").await, said("Not authorized to read this message.\n"));
        assert_eq!(say(&mut ui, "R 2").await, said("Message not found.\n"));
    }

    #[tokio::test]
    async fn a_macro_composes_the_bbs_commands() {
        let mut ui = make_text_ui();
        compose(&mut ui, "N7LEM", "One", "body").await;
        compose(&mut ui, "N7LEM", "Two", "body").await;
        assert_eq!(
            say(&mut ui, "def sw*eep /d*ays:int=30").await,
            vec![Response::Output("Defining SWEEP; end ends it\n".into())]
        );
        assert_eq!(say(&mut ui, "l [and [mine] [not [older [days]]]]").await, vec![]);
        assert_eq!(say(&mut ui, "k [mine]").await, vec![]);
        assert_eq!(say(&mut ui, "end").await, said("SWEEP defined\n"));
        let swept = say(&mut ui, "sweep /days=7").await;
        let [Response::Output(listing), Response::Output(killed), Response::Prompt] = &swept[..]
        else {
            panic!("{swept:?}")
        };
        assert!(listing.contains("One") && listing.contains("Two"), "{listing}");
        assert_eq!(killed, "Message 1 killed.\nMessage 2 killed.\n");
        assert_eq!(say(&mut ui, "end").await, said("*** end outside a definition\n"));
        let help = say(&mut ui, "h").await;
        let [Response::Output(text), Response::Prompt] = &help[..] else { panic!("{help:?}") };
        assert!(text.contains("Macros:\n") && text.contains("  SW[EEP]"), "{text}");
    }

    #[tokio::test]
    async fn didadit_is_not_yet_implemented_and_says_so() {
        let mut ui = make_text_ui();
        assert_eq!(
            say(&mut ui, "DD notes.txt").await,
            said("DIDADIT download 'notes.txt' not yet implemented.\n")
        );
        assert_eq!(say(&mut ui, "DDU").await, said("DIDADIT upload not yet implemented.\n"));
        assert_eq!(say(&mut ui, "DD").await, said("*** Usage: DD file\n"));
    }

    #[tokio::test]
    async fn welcome_message() {
        let ui = make_text_ui();
        let welcome = ui.welcome();
        assert!(welcome.contains("Welcome to the BBS, N7LEM"));
        assert!(welcome.contains("0 messages"));
    }

    #[tokio::test]
    async fn the_welcome_counts_one_message_in_the_singular() {
        let mut ui = make_text_ui();
        let sid = Offer::to(None).sid.line();
        assert_eq!(
            ui.welcome(),
            format!("{sid}\nWelcome to the BBS, N7LEM.\n0 messages, 0 new for you.\n")
        );
        compose(&mut ui, "N7LEM", "One", "the first").await;
        assert_eq!(
            ui.welcome(),
            format!("{sid}\nWelcome to the BBS, N7LEM.\n1 message, 1 new for you.\n")
        );
        compose(&mut ui, "N7LEM", "Two", "the second").await;
        assert_eq!(
            ui.welcome(),
            format!("{sid}\nWelcome to the BBS, N7LEM.\n2 messages, 2 new for you.\n")
        );
    }

    #[tokio::test]
    async fn welcome_includes_sid() {
        let ui = make_text_ui();
        let welcome = ui.welcome();
        assert!(welcome.contains("[noded-"), "welcome should start with SID, got: {welcome}");
        assert!(welcome.starts_with(&Offer::to(None).sid.line()), "got: {welcome}");
    }

    #[tokio::test]
    async fn sysop_welcome() {
        let ui = make_sysop_ui();
        let welcome = ui.welcome();
        assert!(welcome.contains("[Sysop]"), "got: {welcome}");
    }

    #[tokio::test]
    async fn the_prompt_is_a_line_ending_in_the_angle_bracket_linbpq_waits_for_for_a_partner() {
        let ui = make_text_ui();
        assert_eq!(ui.prompt(), "N7LEM BBS> ");
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let bbs = Bbs::new(
            "N7LEM",
            false,
            make_identity(),
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            make_bbs_config(),
        );
        assert_eq!(
            TextUi::new(bbs, Caller::ForwardingPartner(Offer::to(None))).prompt(),
            "N7LEM BBS>\n"
        );
    }

    #[tokio::test]
    async fn a_forwarding_partners_welcome_opens_with_the_sid_it_is_offered() {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let bbs = Bbs::new(
            "N7LEM",
            false,
            make_identity(),
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            make_bbs_config(),
        );
        let offer = crate::mail::fbb::sid::parse_sid("[noded-0.1.0-FHB12$]").unwrap();
        let welcome = TextUi::new(
            bbs,
            Caller::ForwardingPartner(Offer {
                sid: offer,
                open_for: std::time::Duration::from_secs(120),
            }),
        )
        .welcome();
        let sid = format!("[noded-{}-FHB12$]\n", env!("CARGO_PKG_VERSION"));
        assert!(welcome.starts_with(&sid), "got: {welcome}");
    }

    #[tokio::test]
    async fn the_sid_a_forward_session_announces_is_one_we_recognize() {
        let actions = crate::mail::session::AwaitingSid::new_outgoing(
            &crate::types::config::ForwardRemoteConfig::default(),
            Vec::new(),
        )
        .on_connected();
        let crate::mail::session::FwdAction::Send(bytes) = &actions[0] else {
            panic!("the first thing a forward session does is announce itself: {actions:?}");
        };
        let sid = String::from_utf8_lossy(bytes);
        assert!(
            crate::mail::fbb::sid::parse_sid(sid.trim()).is_some(),
            "a peer would not know this for a SID: {sid:?}"
        );
    }
}
