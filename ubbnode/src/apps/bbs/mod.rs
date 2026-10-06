// SPDX-License-Identifier: ISC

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
pub(crate) mod format;
pub(crate) mod mode;
pub(crate) mod sysop;

pub(crate) use controller::{Bbs, Composition, Holding, KillResult, Outgoing, Read, SendResult};

use std::sync::LazyLock;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::apps::command::definitions::Binding;

use crate::apps::command::definitions::Definitions;

use crate::apps::command::definitions::Diagnostic;

use crate::apps::command::definitions::Invocation;

use crate::apps::command::definitions::ValueType;
use crate::apps::command::eval::Bound;
use crate::apps::command::eval::Reads;
use crate::apps::command::eval::Signature;
use crate::apps::node::CommandStack;
use crate::apps::node::Response;
use crate::apps::node::definitions_parser::DefinitionsParser;
use crate::apps::session::State;
use crate::apps::session::mode::Next;
use crate::apps::session::mode::line::Aside;
use crate::apps::session::mode::line::Collected;
use crate::apps::session::mode::line::LineUi;
use crate::mail::fbb::sid;
use crate::mail::fbb::sid::Offer;
use async_trait::async_trait;
use commands::{BbsCommands, BbsContext};

/// Maximum total body size for user-composed messages (1 MiB).
pub(crate) const MAX_BODY_BYTES: usize = 1024 * 1024;

/// The FBB command set the stack answers to.
const BBS: &str = include_str!("definitions/bbs.kdl");

/// The BBS's own list: HELP, which needs the whole stack.
const OWN: &str = include_str!("definitions/ui.kdl");

/// The BBS definitions, parsed once for the binary.
fn bbs_definitions() -> &'static Binding<BbsCommands> {
    static PARSED: LazyLock<Binding<BbsCommands>> = LazyLock::new(|| Binding::compiled_in(BBS));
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
#[derive(Debug, Clone, PartialEq, Eq)]
enum BbsUiCommands {
    Help(Option<String>),
}

const SIGNATURES: &[Signature] = &[Signature {
    operation: "help",
    params: &[Reads::optional("command", ValueType::Word)],
    quals: &[],
}];

impl Bound for BbsUiCommands {
    const NAME: &'static str = "BbsUiCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "help" => Ok(Self::Help(bound.word_opt("command")?)),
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
            Self::ForwardingPartner(offer) => offer,
            Self::User => Offer::to(None),
        }
    }
}

impl TextUi {
    pub(crate) fn new(bbs: Bbs, identity: urf::identity::Local, caller: Caller) -> Self {
        let bbs = Arc::new(Mutex::new(bbs));
        let context = BbsContext::new(bbs.clone(), identity);
        let parser = DefinitionsParser::new(bbs_definitions().clone(), context);
        let mut stack = CommandStack::new(vec![Box::new(parser)]);
        if bbs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_sysop() {
            let sysop = DefinitionsParser::new(sysop::definitions().clone(), bbs.clone());
            stack.push_front(Box::new(sysop));
        }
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
        if crate::apps::session::mode::is_bye(line) {
            return vec![Response::Back];
        }
        match self.own.resolve(line) {
            Ok(bound) => match BbsUiCommands::bind(&bound.verb.bind, &bound) {
                Ok(BbsUiCommands::Help(None)) => self.help(),
                Ok(BbsUiCommands::Help(Some(word))) => vec![Response::Output(
                    crate::apps::node::command::help_on(&word, &self.own, &self.stack),
                )],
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
            let bbs = self.bbs();
            (
                bbs.store(Outgoing::text(composition.kind, composition.dst.clone(), subject, body)),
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
        Self::prompt(self)
    }

    async fn process_line(&mut self, line: &str, state: &mut State) -> Vec<Response> {
        Self::process_line(self, line, state).await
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
mod tests;
