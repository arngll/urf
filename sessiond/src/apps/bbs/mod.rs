// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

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

pub(crate) mod controller;
mod format;
pub(crate) mod mode;

pub use controller::{Bbs, KillResult, MessageContent, Read, SendResult};

use std::sync::{Arc, Mutex, MutexGuard};

use crate::apps::command::definitions::{Definitions, Diagnostic, Invocation, Value};
use crate::apps::command::eval::{Control, Evaluated, Operation};
use crate::apps::command::read::{self, Call, Form};
use crate::apps::node::definitions_parser::DefinitionsParser;
use crate::apps::node::{CommandStack, Response};
use crate::apps::session::mode::Next;
use crate::types::message;

/// Maximum total body size for user-composed messages (1 MiB).
const MAX_BODY_BYTES: usize = 1024 * 1024;

/// How many messages LIST shows when not told.
const PAGE: usize = 20;

/// The FBB command set the stack answers to.
const BBS: &str = include_str!("definitions/bbs.kdl");

/// The BBS's own commands: SEND, which starts a composition the UI
/// collects, and HELP, which needs the whole stack.
const OWN: &str = include_str!("definitions/ui.kdl");

/// BBS session states for multi-line input (send flow).
#[derive(Debug, PartialEq)]
enum State {
    /// Waiting for a command.
    Command,
    /// Prompted for subject line after S/SB/SP command.
    GettingSubject { msg_type: message::Type, to: String, at: String },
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
    state: State,
}

fn text(text: String) -> Result<Evaluated, Diagnostic> {
    Ok(Evaluated::value(Value::Text(text)))
}

fn store_error(e: crate::store::StoreError) -> Diagnostic {
    log::error!("BBS store error: {e}");
    Diagnostic::Malformed {
        verb: "BBS".to_owned(),
        what: "system error, please try again".to_owned(),
    }
}

fn int(bound: &Invocation<'_>, i: usize) -> Option<i64> {
    match bound.params.get(i) {
        Some(Value::Int(n)) => Some(*n),
        _ => None,
    }
}

fn word(bound: &Invocation<'_>, i: usize) -> String {
    bound.params.get(i).map(ToString::to_string).unwrap_or_default()
}

fn flag(bound: &Invocation<'_>, name: &str) -> bool {
    matches!(bound.quals.get(name), Some(Value::Bool(true)))
}

fn message_id(bound: &Invocation<'_>) -> message::Id {
    message::Id(u32::try_from(int(bound, 0).unwrap_or(0)).unwrap_or(u32::MAX))
}

fn lock(bbs: &Mutex<Bbs>) -> MutexGuard<'_, Bbs> {
    bbs.lock().unwrap_or_else(|e| e.into_inner())
}

/// An operation over the controller, worth the text of what it lists
/// or does.
fn over<F>(bbs: &Arc<Mutex<Bbs>>, f: F) -> Operation
where
    F: Fn(&mut Bbs, &Invocation<'_>) -> Result<String, crate::store::StoreError> + Send + 'static,
{
    let bbs = bbs.clone();
    Operation::sync(move |bound, _| text(f(&mut lock(&bbs), bound).map_err(store_error)?))
}

/// A profile setting: the value given, stored, and "<Label> updated.".
fn sets<F>(bbs: &Arc<Mutex<Bbs>>, label: &'static str, f: F) -> Operation
where
    F: Fn(&Bbs, &str) -> Result<(), crate::store::StoreError> + Send + 'static,
{
    over(bbs, move |bbs, bound| {
        f(bbs, &word(bound, 0))?;
        Ok(format!("{label} updated.\n"))
    })
}

/// The FBB set as a definitions parser over the shared controller.
fn parser(bbs: &Arc<Mutex<Bbs>>) -> DefinitionsParser {
    DefinitionsParser::new(
        Definitions::parse(BBS).expect("the BBS definitions are checked by their test"),
    )
    .on("BYE", Operation::sync(|_, _| Ok(Evaluated::then(Control::Exit))))
    .on("QUIT", Operation::sync(|_, _| Ok(Evaluated::then(Control::Exit))))
    .on("READ", over(bbs, |bbs, bound| Ok(format::format_message(&bbs.read(message_id(bound))?))))
    .on(
        "KILL",
        over(bbs, |bbs, bound| Ok(format::format_kill_result(&bbs.kill(message_id(bound))?))),
    )
    .on(
        "LIST",
        over(bbs, |bbs, bound| {
            let headers = if flag(bound, "MINE") {
                bbs.list_mine()?
            } else if flag(bound, "NEW") {
                bbs.list_new()?
            } else {
                bbs.list_all(int(bound, 0).map_or(PAGE, |n| n as usize))?
            };
            Ok(format::format_message_list(&headers))
        }),
    )
    .on(
        "LB",
        over(bbs, |bbs, bound| {
            Ok(format::format_message_list(&bbs.list_bulletins(&word(bound, 0))?))
        }),
    )
    .on(
        "LT",
        over(bbs, |bbs, bound| Ok(format::format_message_list(&bbs.list_to(&word(bound, 0))?))),
    )
    .on("NAME", sets(bbs, "Name", Bbs::set_name))
    .on("HOMEBBS", sets(bbs, "HomeBBS", Bbs::set_homebbs))
    .on("QTH", sets(bbs, "QTH", Bbs::set_qth))
    .on("ZIP", sets(bbs, "ZIP", Bbs::set_zip))
    .on("PASSWORD", sets(bbs, "Password", Bbs::set_password))
    .on("PROFILE", over(bbs, |bbs, _| Ok(format::format_profile(&bbs.view_profile()?))))
    .on(
        "DD",
        Operation::sync(|bound, _| {
            text(format!("DIDADIT download '{}' not yet implemented.\n", word(bound, 0)))
        }),
    )
    .on("DDU", Operation::sync(|_, _| text("DIDADIT upload not yet implemented.\n".to_owned())))
}

impl TextUi {
    pub fn new(bbs: Bbs) -> Self {
        let bbs = Arc::new(Mutex::new(bbs));
        let stack = CommandStack::new(vec![Box::new(parser(&bbs))]);
        let own =
            Definitions::parse(OWN).expect("the BBS's own definitions are checked by their test");
        Self { bbs, own, stack, state: State::Command }
    }

    fn bbs(&self) -> MutexGuard<'_, Bbs> {
        lock(&self.bbs)
    }

    /// The callsign of the logged-in user.
    pub fn call(&self) -> String {
        self.bbs().call().to_owned()
    }

    /// Generate the BBS prompt string: a line ending in `>`, which a
    /// LinBPQ forwarding partner waits for before proposing.
    pub fn prompt(&self) -> String {
        format!("{} BBS>\n", self.bbs().call())
    }

    /// Generate a welcome message for the user.
    ///
    /// Includes our SID line first, so the remote can detect that we
    /// support FBB forwarding and optionally respond with its own SID
    /// to trigger forwarding mode.
    pub fn welcome(&self) -> String {
        let sid = our_sid_line();
        let bbs = self.bbs();
        let total = bbs.message_count().unwrap_or(0);
        let new_count = bbs.count_new().unwrap_or(0);
        let sysop = if bbs.is_sysop() { " [Sysop]" } else { "" };
        format!(
            "{sid}\nWelcome to the BBS, {}{sysop}.\n{total} messages, {new_count} new for you.\n",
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
        if line.eq_ignore_ascii_case("/b") || line.eq_ignore_ascii_case("/bye") {
            return vec![Response::Transition(Next::Node)];
        }
        match read::read(line, &self.own) {
            Ok(Form::Call(call)) if call.verb.name == "SEND" => self.begin_send(&call),
            Ok(Form::Call(_)) => self.help(),
            Ok(Form::Computed(_)) | Err(Diagnostic::Unknown(_)) => {
                self.stack.dispatch(line, session).await
            }
            Err(shown) => vec![Response::Output(format!("{shown}\n")), Response::Prompt],
        }
    }

    fn help(&self) -> Vec<Response> {
        let mut entries = self.own.help();
        entries.extend(self.stack.help_entries());
        vec![Response::Output(crate::apps::node::command::format_help(&entries)), Response::Prompt]
    }

    /// SEND as read: whom to, the route after `@`, and which kind;
    /// the subject and body are collected line by line after.
    fn begin_send(&mut self, call: &Call) -> Vec<Response> {
        let usage = || {
            vec![Response::Output(format!("*** Usage: {}\n", call.verb.usage())), Response::Prompt]
        };
        let to = match call.params.first() {
            Some(read::Arg::Value(Value::Word(to))) => to.to_ascii_uppercase(),
            _ => return usage(),
        };
        let at = match call.params.get(1) {
            None => String::new(),
            Some(read::Arg::Value(Value::Text(route))) => match route.trim().strip_prefix('@') {
                Some(at) => at.trim().to_ascii_uppercase(),
                None => return usage(),
            },
            Some(_) => return usage(),
        };
        let given =
            |name: &str| matches!(call.quals.get(name), Some(read::Arg::Value(Value::Bool(true))));
        let msg_type = if given("BULLETIN") {
            message::Type::Bulletin
        } else if given("TRAFFIC") {
            message::Type::Traffic
        } else {
            message::Type::Personal
        };
        self.state = State::GettingSubject { msg_type, to, at };
        vec![Response::Output("Subject:\n".into())]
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

/// Generate our SID string for BBS welcome and forwarding sessions.
///
/// Advertises FBB compressed, hierarchical addressing, and blocked
/// protocol support.
pub fn our_sid_line() -> String {
    use crate::mail::fbb::sid::{self, SidFlags};
    let flags = SidFlags {
        fbb_compressed: true,
        hierarchical: true,
        fbb_blocked: true,
        ..Default::default()
    };
    sid::generate_sid("ubpq", env!("CARGO_PKG_VERSION"), &flags)
}

/// Check whether a line is a SID.
pub fn is_sid_line(line: &str) -> bool {
    crate::mail::fbb::sid::parse_sid(line).is_some()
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
            sysop_calls: vec!["SYSOP".into()],
            otp_keyphrase: None,
            filter_config: Default::default(),
            session_timeout: std::time::Duration::from_secs(1800),
        }
    }

    fn make_text_ui() -> TextUi {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let bbs = Bbs::new(
            "N7LEM",
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            make_bbs_config(),
        );
        TextUi::new(bbs)
    }

    fn make_sysop_ui() -> TextUi {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let mut config = make_bbs_config();
        config.sysop_calls = vec!["N7LEM".into()];
        let bbs = Bbs::new(
            "N7LEM",
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            config,
        );
        TextUi::new(bbs)
    }

    async fn say(ui: &mut TextUi, line: &str) -> Vec<Response> {
        let id = crate::types::station::Id::parse("N7LEM").unwrap();
        let mut session = crate::apps::session::State::new(id.clone(), false, id);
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
                "BYE", "QUIT", "READ", "KILL", "LIST", "LB", "LT", "NAME", "HOMEBBS", "QTH", "ZIP",
                "PASSWORD", "PROFILE", "DD", "DDU"
            ]
        );
        assert_eq!(bbs.abbrev("lm"), Some("list /mine"));
        assert_eq!(bbs.abbrev("LN"), Some("list /new"));
        assert_eq!(bbs.command("l").unwrap().usage(), "L[IST] [count] [/MI[NE]] [/NE[W]]");
        assert_eq!(bbs.command("lb").unwrap().usage(), "LB [category]");
        assert_eq!(bbs.command("lt").unwrap().usage(), "LT call");
        assert_eq!(bbs.command("r").unwrap().usage(), "R[EAD] n");
        assert_eq!(bbs.command("pa").unwrap().usage(), "PA[SSWORD] password");
        assert_eq!(bbs.command("dd").unwrap().name, "DD");
        assert_eq!(bbs.command("ddu").unwrap().name, "DDU");
        let own = Definitions::parse(OWN).unwrap();
        let names: Vec<&str> = own.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["SEND", "HELP"]);
        assert_eq!(own.abbrev("sp"), Some("send /personal"));
        assert_eq!(own.abbrev("SB"), Some("send /bulletin"));
        assert_eq!(own.abbrev("ST"), Some("send /traffic"));
        assert_eq!(own.abbrev("?"), Some("help"));
        assert_eq!(
            own.command("s").unwrap().usage(),
            "S[END] to [route] [/PE[RSONAL]] [/BU[LLETIN]] [/TR[AFFIC]]"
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
        assert_eq!(say(&mut ui, "q").await, vec![Response::Disconnect]);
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
        assert!(text.contains("  NA[ME]"), "{text}");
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
        let usage = said("*** Usage: S[END] to [route] [/PE[RSONAL]] [/BU[LLETIN]] [/TR[AFFIC]]\n");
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
    async fn read_and_kill_by_number() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "R 42").await, said("Message not found.\n"));
        assert_eq!(say(&mut ui, "R").await, said("*** Usage: R[EAD] n\n"));
        assert_eq!(say(&mut ui, "R x").await, said("*** READ: n takes an integer, not \"x\"\n"));
        compose(&mut ui, "N7LEM", "Test subject", "Test body").await;
        let read = say(&mut ui, "R 1").await;
        let [Response::Output(text), Response::Prompt] = &read[..] else { panic!("{read:?}") };
        assert!(text.contains("Test subject") && text.contains("Test body"), "{text}");
        let killed = say(&mut ui, "K 1").await;
        assert!(
            matches!(&killed[..], [Response::Output(text), Response::Prompt] if text.contains("killed")),
            "{killed:?}"
        );
        assert_eq!(say(&mut ui, "k").await, said("*** Usage: K[ILL] n\n"));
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
        assert_eq!(say(&mut ui, "L 5").await, listed);
        for line in ["LM", "LN", "LB", "LB WX", "LT VK2DOT", "list /mine", "l /new"] {
            let responses = say(&mut ui, line).await;
            assert!(
                matches!(&responses[..], [Response::Output(_), Response::Prompt]),
                "{line}: {responses:?}"
            );
        }
        assert_eq!(say(&mut ui, "LT").await, said("*** Usage: LT call\n"));
        assert_eq!(say(&mut ui, "L /mine /new").await, said("*** LIST: only one of /MINE, /NEW\n"));
    }

    #[tokio::test]
    async fn unknown_command() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "XYZZY").await, said("*** Unknown command: XYZZY\n"));
    }

    #[tokio::test]
    async fn the_profile_commands_store_what_they_are_given() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "NAME John Smith").await, said("Name updated.\n"));
        assert_eq!(say(&mut ui, "NA Test").await, said("Name updated.\n"));
        assert_eq!(say(&mut ui, "NAME").await, said("*** Usage: NA[ME] name\n"));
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
        let bbs = Bbs::new(
            "N7LEM",
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            make_bbs_config(),
        );
        let mut ui = TextUi::new(bbs);

        assert_eq!(
            say(&mut ui, "PASSWORD The quick fox, 2 hops!").await,
            said("Password updated.\n")
        );
        let verify = |plain: &str| crate::apps::auth::verify_password(&profiles, "N7LEM", plain);
        assert!(verify("The quick fox, 2 hops!").unwrap());
        assert!(!verify("The").unwrap());
        assert!(!verify("the quick fox, 2 hops!").unwrap());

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
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            controller::tests_support::forward_for(&messages, &profiles, &wp),
            make_bbs_config(),
        );
        let mut ui = TextUi::new(bbs);

        assert_eq!(say(&mut ui, "R 1").await, said("Not authorized to read this message.\n"));
        assert_eq!(say(&mut ui, "R 2").await, said("Message not found.\n"));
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
    async fn welcome_includes_sid() {
        let ui = make_text_ui();
        let welcome = ui.welcome();
        assert!(welcome.contains("[ubpq-"), "welcome should start with SID, got: {welcome}");
        assert!(welcome.contains("FHB$]"), "SID should include FHB$ flags, got: {welcome}");
    }

    #[tokio::test]
    async fn sysop_welcome() {
        let ui = make_sysop_ui();
        let welcome = ui.welcome();
        assert!(welcome.contains("[Sysop]"), "got: {welcome}");
    }

    #[tokio::test]
    async fn the_prompt_is_a_line_ending_in_the_angle_bracket_linbpq_waits_for() {
        let ui = make_text_ui();
        assert_eq!(ui.prompt(), "N7LEM BBS>\n");
    }

    #[tokio::test]
    async fn is_sid_line_detects_sids() {
        assert!(is_sid_line("[FBB-7.00-FHB$]"));
        assert!(is_sid_line("[ubpq-0.1.0-FHB$]"));
        assert!(is_sid_line("  [WL2K-4.0-B2FH$]  "));
        assert!(is_sid_line("[RMS Express-1.5.43.0-B2FHIM$]"));
    }

    #[tokio::test]
    async fn is_sid_line_rejects_non_sids() {
        assert!(!is_sid_line("HELLO"));
        assert!(!is_sid_line("[no dollar sign]"));
        assert!(!is_sid_line("just text $]"));
        assert!(!is_sid_line(""));
    }

    #[tokio::test]
    async fn is_sid_line_accepts_minimal_sid() {
        // Minimal valid SID with brackets and dollar sign.
        assert!(is_sid_line("[$]"));
    }

    #[tokio::test]
    async fn the_sid_a_forward_session_announces_is_one_we_recognize() {
        let actions = crate::mail::session::AwaitingSid::new_outgoing(Vec::new()).on_connected();
        let crate::mail::session::FwdAction::Send(bytes) = &actions[0] else {
            panic!("the first thing a forward session does is announce itself: {actions:?}");
        };
        let sid = String::from_utf8_lossy(bytes);
        assert!(is_sid_line(sid.trim()), "a peer would not know this for a SID: {sid:?}");
    }

    #[tokio::test]
    async fn our_sid_line_format() {
        let sid = our_sid_line();
        assert!(sid.starts_with("[ubpq-"), "got: {sid}");
        assert!(sid.contains("FHB$]"), "expected FHB$ flags, got: {sid}");
    }
}
