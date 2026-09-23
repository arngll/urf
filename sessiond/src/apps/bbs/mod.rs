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

pub(crate) use controller::{Bbs, Composition, KillResult, Outgoing, Read, SendResult};

use std::sync::LazyLock;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::apps::command::definitions::{Definitions, Diagnostic, Invocation};
use crate::apps::command::eval::{Bound, Signature};
use crate::apps::node::definitions_parser::DefinitionsParser;
use crate::apps::node::{CommandStack, Response};
use crate::apps::session::State;
use crate::apps::session::mode::Next;
use crate::apps::session::mode::line::{Aside, Collected, LineUi};
use crate::mail::fbb::sid::{self, Offer};
use async_trait::async_trait;
use commands::{BbsCommands, BbsContext};

/// Maximum total body size for user-composed messages (1 MiB).
pub(crate) const MAX_BODY_BYTES: usize = 1024 * 1024;

/// The FBB command set the stack answers to.
const BBS: &str = include_str!("definitions/bbs.kdl");

/// The BBS's own list: HELP, which needs the whole stack.
const OWN: &str = include_str!("definitions/ui.kdl");

/// The BBS definitions, parsed once for the binary.
fn bbs_definitions() -> &'static Definitions {
    static PARSED: LazyLock<Definitions> = LazyLock::new(|| {
        Definitions::parse(BBS).expect("the BBS definitions are checked by their test")
    });
    &PARSED
}

/// The BBS UI's own definitions, parsed once for the binary.
fn own_definitions() -> &'static Definitions {
    static PARSED: LazyLock<Definitions> = LazyLock::new(|| {
        Definitions::parse(OWN).expect("the BBS's own definitions are checked by their test")
    });
    &PARSED
}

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

pub(crate) struct Composer {
    composition: Composition,
    subject: Option<String>,
    lines: Vec<String>,
    total: usize,
}

impl Composer {
    fn new(composition: Composition) -> Self {
        let subject = composition.subject.clone();
        Self { composition, subject, lines: Vec::new(), total: 0 }
    }
}

const BODY_PROMPT: &str = "Enter message body. /EX to send, /ABORT to cancel.\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Greeting,
    Offered,
    Serving,
}

/// Interactive text UI for BBS sessions.
///
/// Owns a [`Bbs`] controller, shared with the operations on its
/// command stack.  Reads its own commands first, then the stack.
pub(crate) struct TextUi {
    bbs: Arc<Mutex<Bbs>>,
    own: Definitions,
    stack: CommandStack,
    collect: Option<Composer>,
    caller: Caller,
    stage: Stage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Caller {
    ForwardingPartner(Offer),
    User,
}

impl Caller {
    pub(crate) fn offer(self) -> Offer {
        match self {
            Caller::ForwardingPartner(offer) => offer,
            Caller::User => Offer::to(None),
        }
    }
}

impl TextUi {
    pub(crate) fn new(bbs: Bbs, identity: crate::identity::Local, caller: Caller) -> Self {
        let bbs = Arc::new(Mutex::new(bbs));
        let context = BbsContext::new(bbs.clone(), identity);
        let parser = DefinitionsParser::<BbsCommands>::new(bbs_definitions().clone(), context)
            .expect("the BBS definitions are held to BbsCommands by their test");
        let stack = CommandStack::new(vec![Box::new(parser)]);
        Self {
            bbs,
            own: own_definitions().clone(),
            stack,
            collect: None,
            caller,
            stage: Stage::Greeting,
        }
    }

    fn bbs(&self) -> MutexGuard<'_, Bbs> {
        self.bbs.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn offer(&self) -> Offer {
        self.caller.offer()
    }

    /// Generate the BBS prompt string: for a forwarding partner a line
    /// ending in `>`, which a LinBPQ forwarding partner waits for
    /// before proposing.
    pub(crate) fn prompt(&self) -> String {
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
    pub(crate) fn welcome(&self) -> String {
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

    pub(crate) async fn process_line(
        &mut self,
        line: &str,
        session: &mut crate::apps::session::State,
    ) -> Vec<Response> {
        if self.stack.defining() {
            return self.stack.dispatch(line, session).await;
        }
        let line = line.trim();
        if self.stage == Stage::Offered {
            self.stage = Stage::Serving;
            if let Some(theirs) = sid::parse_sid(line) {
                log::info!("BBS {}: remote sent SID, entering FBB relay: {line}", session.id);
                return vec![Response::Transition(Next::FbbRelay {
                    ours: self.offer().sid,
                    theirs,
                })];
            }
        }
        if line.is_empty() {
            return Vec::new();
        }
        if line.eq_ignore_ascii_case("/b") || line.eq_ignore_ascii_case("/bye") {
            return vec![Response::Transition(Next::Node)];
        }
        match self.own.resolve(line) {
            Ok(bound) => match BbsUiCommands::bind(&bound.verb.bind, &bound) {
                Ok(BbsUiCommands::Help) => self.help(),
                Err(shown) => vec![Response::Output(format!("{shown}\n"))],
            },
            Err(Diagnostic::Unknown(_)) => {
                let responses = self.stack.dispatch(line, session).await;
                let composition = self.bbs().take_composition();
                if let Some(composition) = composition {
                    self.collect = Some(Composer::new(composition));
                }
                responses
            }
            Err(shown) => vec![Response::Output(format!("{shown}\n"))],
        }
    }

    fn help(&self) -> Vec<Response> {
        let mut entries = self.own.help();
        entries.extend(self.stack.help_entries());
        vec![Response::Output(crate::apps::node::command::format_help(&entries))]
    }

    pub(crate) async fn store_message(
        &mut self,
        composition: &Composition,
        subject: &str,
        body: &str,
    ) -> Vec<Response> {
        let (stored, forward) = {
            let mut bbs = self.bbs();
            (
                bbs.store(Outgoing::text(
                    composition.kind,
                    &composition.to,
                    &composition.at,
                    subject,
                    body,
                )),
                bbs.forward(),
            )
        };
        match stored {
            Ok(result) => {
                if let Err(e) = forward.route_pending().await {
                    log::warn!("BBS: message stored but the forward task did not answer: {e}");
                }
                vec![Response::Output(format::format_send_result(&result))]
            }
            Err(e) => {
                log::error!("BBS send error: {e}");
                vec![Response::Output("*** System error, please try again.\n".into())]
            }
        }
    }
}

#[async_trait]
impl LineUi for TextUi {
    type Collect = Composer;

    fn stack(&self) -> &CommandStack {
        &self.stack
    }

    fn greeting(&mut self) -> Option<String> {
        if self.stage != Stage::Greeting {
            return None;
        }
        self.stage = Stage::Offered;
        Some(self.welcome())
    }

    fn prompt(&self, _state: &State) -> String {
        TextUi::prompt(self)
    }

    async fn process_line(&mut self, line: &str, state: &mut State) -> Vec<Response> {
        TextUi::process_line(self, line, state).await
    }

    fn to_collect(&mut self) -> Option<Composer> {
        self.collect.take()
    }

    fn begin(&self, composer: &Composer) -> Vec<Response> {
        let asked = if composer.subject.is_some() { BODY_PROMPT } else { "Subject:\n" };
        vec![Response::Output(asked.into())]
    }

    async fn collected(
        &mut self,
        composer: &mut Composer,
        line: &str,
        _state: &mut State,
    ) -> Collected {
        let Some(subject) = &composer.subject else {
            let subject = line.trim();
            if subject.is_empty() {
                return Collected::Said(vec![
                    Response::Output("Subject cannot be empty\n".into()),
                    Response::Output("Subject:\n".into()),
                ]);
            }
            composer.subject = Some(subject.to_owned());
            return Collected::Said(vec![Response::Output(BODY_PROMPT.into())]);
        };
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper == "/EX" || trimmed == "\x1A" {
            let body = composer.lines.join("\n");
            return Collected::Done(
                self.store_message(&composer.composition, subject, &body).await,
            );
        }
        if upper == "/ABORT" {
            return Collected::Done(vec![Response::Output("Message aborted.\n".into())]);
        }
        composer.total += line.len() + 1;
        if composer.total > MAX_BODY_BYTES {
            return Collected::Done(vec![Response::Output(
                "Message too large — aborted.\n".into(),
            )]);
        }
        composer.lines.push(line.to_owned());
        Collected::More
    }

    async fn aside(&mut self, state: &State) -> Aside {
        if self.stage != Stage::Offered {
            return std::future::pending().await;
        }
        tokio::time::sleep(self.offer().open_for).await;
        log::info!("BBS {}: did not answer our SID", state.id);
        Aside::Hangup
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::mail::BbsConfig;
    use crate::store::{message as message_store, profile, wp};
    use crate::types::{message, station};

    use super::*;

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

    fn who(text: &str) -> station::Callsign {
        station::Callsign::of(text).unwrap()
    }

    fn make_identity() -> crate::identity::Local {
        crate::identity::Local::new(crate::identity::store::Handle::in_memory())
    }

    fn make_text_ui() -> TextUi {
        let t = controller::tests_support::bbs("N7LEM", false, make_bbs_config());
        TextUi::new(t.bbs, t.identity, Caller::User)
    }

    fn make_sysop_ui() -> TextUi {
        let t = controller::tests_support::bbs("N7LEM", true, make_bbs_config());
        TextUi::new(t.bbs, t.identity, Caller::User)
    }

    async fn say(ui: &mut TextUi, line: &str) -> Vec<Response> {
        let id = crate::types::station::Id::parse("N7LEM").unwrap();
        let mut session =
            crate::apps::session::State::new(id.clone(), crate::apps::session::Proven::Nothing, id);
        ui.process_line(line, &mut session).await.into_iter().collect()
    }

    fn said(text: &str) -> Vec<Response> {
        vec![Response::Output(text.to_owned())]
    }

    fn left_to_compose(ui: &mut TextUi) -> Composition {
        match ui.to_collect() {
            Some(composer) => composer.composition,
            None => panic!("the command left no message to collect"),
        }
    }

    async fn compose(ui: &mut TextUi, to: &str, subject: &str, body: &str) {
        say(ui, &format!("S {to}")).await;
        let composition = left_to_compose(ui);
        let sent = ui.store_message(&composition, subject, body).await;
        assert!(
            matches!(&sent[..], [Response::Output(text)] if text.contains("saved")),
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
                "EXIT",
                "NODE",
                "CHAT",
                "OPERATOR",
                "VERSION",
                "USERS",
                "SEND",
                "REPLY",
                "COPY",
                "READ",
                "KILL",
                "UNKILL",
                "DELIVERED",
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
            "L[IST] [which] [/R[EVERSE]] [/L[AST]=int] [/TO=station] [/F[ROM]=station] \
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
    async fn an_empty_line_says_nothing_and_is_prompted_again() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "").await, vec![], "the loop's next turn prompts");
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
        let [Response::Output(text)] = &help[..] else { panic!("{help:?}") };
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
    async fn send_settles_the_header_and_leaves_the_message_to_collect() {
        let mut ui = make_text_ui();
        assert!(say(&mut ui, "S VK2DOT").await.is_empty());
        let composition = left_to_compose(&mut ui);
        assert_eq!(
            (composition.kind, composition.to.as_str(), composition.at.as_str()),
            (message::Type::Personal, "VK2DOT", "")
        );
        assert_eq!(composition.subject, None, "SEND knows no subject; it is asked for");

        let sent = ui.store_message(&composition, "Hello there", "Line 1\nLine 2").await;
        assert!(
            matches!(&sent[..], [Response::Output(text)] if text.contains("saved")),
            "{sent:?}"
        );
    }

    #[tokio::test]
    async fn the_send_abbreviations_choose_the_kind_and_the_route_follows_at() {
        let header = |c: &Composition| (c.kind, c.to.clone(), c.at.clone());
        let mut ui = make_text_ui();
        say(&mut ui, "SB WX @ NOAM").await;
        assert_eq!(
            header(&left_to_compose(&mut ui)),
            (message::Type::Bulletin, "WX".to_owned(), "NOAM".to_owned())
        );
        say(&mut ui, "st w1aw @noam").await;
        assert_eq!(
            header(&left_to_compose(&mut ui)),
            (message::Type::Traffic, "W1AW".to_owned(), "NOAM".to_owned())
        );
        say(&mut ui, "SP VK2DOT").await;
        assert_eq!(left_to_compose(&mut ui).kind, message::Type::Personal);
        say(&mut ui, "send /bulletin WX").await;
        assert_eq!(left_to_compose(&mut ui).kind, message::Type::Bulletin);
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
        assert!(ui.to_collect().is_none(), "a refused SEND leaves nothing to collect");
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
        let [Response::Output(text)] = &read[..] else { panic!("{read:?}") };
        assert!(text.contains("Test subject") && text.contains("Test body"), "{text}");
        let killed = say(&mut ui, "K 1").await;
        assert!(
            matches!(&killed[..], [Response::Output(text)] if text.contains("killed")),
            "{killed:?}"
        );
        assert_eq!(say(&mut ui, "k").await, said("*** Usage: K[ILL] which\n"));
        compose(&mut ui, "N7LEM", "Second", "body").await;
        compose(&mut ui, "N7LEM", "Third", "body").await;
        let both = say(&mut ui, "r [list [mine]]").await;
        let [Response::Output(text)] = &both[..] else { panic!("{both:?}") };
        assert!(text.contains("Second") && text.contains("Third"), "{text}");
        let killed = say(&mut ui, "k [mine]").await;
        let [Response::Output(text)] = &killed[..] else { panic!("{killed:?}") };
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
            matches!(&empty[..], [Response::Output(text)] if text.contains("No messages")),
            "{empty:?}"
        );
        compose(&mut ui, "VK2DOT", "Test", "body").await;
        let listed = say(&mut ui, "L").await;
        let [Response::Output(text)] = &listed[..] else { panic!("{listed:?}") };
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
            assert!(matches!(&responses[..], [Response::Output(_)]), "{line}: {responses:?}");
        }
        assert_eq!(
            say(&mut ui, "L>").await,
            said(
                "*** Usage: L[IST] [which] [/R[EVERSE]] [/L[AST]=int] [/TO=station] \
                 [/F[ROM]=station] [/A[T]=word] [/P[ERSONAL]] [/B[ULLETIN]=word] [/T[RAFFIC]]\n"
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
                matches!(&profile[..], [Response::Output(text)] if text.contains("Call:")),
                "{profile:?}"
            );
        }

        let looked_up = say(&mut ui, "INFO N7LEM").await;
        let [Response::Output(shown)] = &looked_up[..] else { panic!("{looked_up:?}") };
        assert!(shown.contains("N7LEM"), "{shown}");
        assert!(shown.contains("Test"), "the name it was given: {shown}");
        assert!(shown.contains("W1AW"), "the home BBS it was given: {shown}");
        assert!(shown.contains("New York City"), "the QTH it was given: {shown}");
        assert!(shown.contains("10001"), "the zip it was given: {shown}");
    }

    #[tokio::test]
    async fn the_home_bbs_a_station_gave_answers_info_at() {
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "NAME Dan").await, said("Name updated.\n"));
        assert_eq!(say(&mut ui, "HOMEBBS KZ2X").await, said("HomeBBS updated.\n"));
        assert_eq!(
            say(&mut ui, "I@ KZ2X").await,
            said(
                "Callsign   Name             Home BBS         QTH              Zip\n\
                 N7LEM      Dan              KZ2X             -                -\n"
            ),
            "the White Pages is off; the profile is what this node knows"
        );
    }

    #[tokio::test]
    async fn a_station_this_node_knows_nothing_of_is_said_to_be_unknown() {
        let mut ui = make_text_ui();
        assert_eq!(
            say(&mut ui, "INFO VK2DOT").await,
            said("Nobody here by that name, and the White Pages is not enabled.\n"),
            "an empty directory that is switched off is not the same as knowing nobody"
        );
    }

    #[tokio::test]
    async fn a_password_is_the_rest_of_the_line_as_typed() {
        let t = controller::tests_support::bbs("N7LEM", false, make_bbs_config());
        let identity = t.identity;
        let mut ui = TextUi::new(t.bbs, identity.clone(), Caller::User);

        assert_eq!(
            say(&mut ui, "PASSWORD The quick fox, 2 hops!").await,
            said("Password updated.\n")
        );
        use crate::identity::Verified;
        let user = Verified::Authenticated { sysop: false };
        assert_eq!(identity.verify(&who("N7LEM"), "The quick fox, 2 hops!").await.unwrap(), user);
        assert_eq!(identity.verify(&who("N7LEM"), "The").await.unwrap(), Verified::Failed);
        assert_eq!(
            identity.verify(&who("N7LEM"), "the quick fox, 2 hops!").await.unwrap(),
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
            killed: false,
            held: false,
            delivered: false,
        };
        messages.create_message(hdr, "secret").unwrap();
        let bbs = Bbs::new(
            who("N7LEM"),
            false,
            controller::Mail {
                messages: messages.clone(),
                profiles: profiles.clone(),
                wp: wp.clone(),
                forward: controller::tests_support::forward_for(
                    &messages,
                    &profiles,
                    &wp,
                    &controller::tests_support::hadr(),
                ),
                config: make_bbs_config(),
            },
        );
        let mut ui = TextUi::new(bbs, make_identity(), Caller::User);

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
        for line in ["l [and [mine] [not [older [days]]]]", "k [mine]"] {
            assert_eq!(say(&mut ui, line).await, vec![], "{line} should want another line");
        }
        assert_eq!(say(&mut ui, "end").await, said("SWEEP defined\n"));
        let swept = say(&mut ui, "sweep /days=7").await;
        let [Response::Output(listing), Response::Output(killed)] = &swept[..] else {
            panic!("{swept:?}")
        };
        assert!(listing.contains("One") && listing.contains("Two"), "{listing}");
        assert_eq!(killed, "Message 1 killed.\nMessage 2 killed.\n");
        assert_eq!(say(&mut ui, "end").await, said("*** end outside a definition\n"));
        say(&mut ui, "def n*oop").await;
        assert_eq!(say(&mut ui, "/b").await, said("*** Unknown command: /b\n"), "a body line");
        assert_eq!(say(&mut ui, "lm").await, vec![], "a body line, not a listing");
        assert_eq!(say(&mut ui, "end").await, said("NOOP defined\n"));
        let help = say(&mut ui, "h").await;
        let [Response::Output(text)] = &help[..] else { panic!("{help:?}") };
        assert!(text.contains("Macros:\n") && text.contains("  SW[EEP]"), "{text}");
    }

    #[tokio::test]
    async fn dd_and_ddu_hand_the_session_to_didadit() {
        use crate::apps::session::mode::didadit::Transfer;
        let mut ui = make_text_ui();
        assert_eq!(say(&mut ui, "DD notes.txt").await, said("No such message.\n"));
        assert_eq!(
            say(&mut ui, "DDU").await,
            vec![
                Response::Output("Send your file over DIDADIT.\n".to_owned()),
                Response::Transition(Next::Didadit(Transfer::Upload)),
            ]
        );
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
            who("N7LEM"),
            false,
            controller::Mail {
                messages: messages.clone(),
                profiles: profiles.clone(),
                wp: wp.clone(),
                forward: controller::tests_support::forward_for(
                    &messages,
                    &profiles,
                    &wp,
                    &controller::tests_support::hadr(),
                ),
                config: make_bbs_config(),
            },
        );
        assert_eq!(
            TextUi::new(bbs, make_identity(), Caller::ForwardingPartner(Offer::to(None))).prompt(),
            "N7LEM BBS>\n"
        );
    }

    #[tokio::test]
    async fn a_forwarding_partners_welcome_opens_with_the_sid_it_is_offered() {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = wp::Handle::open(Path::new(":memory:"), false).unwrap();
        let bbs = Bbs::new(
            who("N7LEM"),
            false,
            controller::Mail {
                messages: messages.clone(),
                profiles: profiles.clone(),
                wp: wp.clone(),
                forward: controller::tests_support::forward_for(
                    &messages,
                    &profiles,
                    &wp,
                    &controller::tests_support::hadr(),
                ),
                config: make_bbs_config(),
            },
        );
        let offer = crate::mail::fbb::sid::parse_sid("[noded-0.1.0-FHB12$]").unwrap();
        let welcome = TextUi::new(
            bbs,
            make_identity(),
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
            &crate::types::config::ForwardRemoteConfig::new(
                crate::types::station::Id::parse("W1AW").unwrap(),
            ),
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
