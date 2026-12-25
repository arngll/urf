// SPDX-License-Identifier: ISC

//! The BBS, divided into a model, a view and a controller.
//!
//! - **Model**: the message and profile stores
//!   (`messagesd_client::message::Handle` and `userd_client::profile::Handle`).
//! - **Controller**: [`Bbs`], which holds the state of one session and its
//!   store handles.  Its methods take parsed arguments and return
//!   structured data.
//! - **View**: [`TextUi`], which reads commands from an interactive
//!   session, runs each one against the controller, and renders the results
//!   as text.  The commands are FBB's, and are read from their definitions.
//!
//! Design: [bbs-mvc](/docs/ubbnode/design/bbs-mvc.md),
//! [command-definitions](/docs/ubbnode/design/command-definitions.md)

pub(crate) mod commands;
pub(crate) mod format;
pub(crate) mod mode;
pub(crate) mod sysop;

pub(crate) use messagesd_client::bbs::{
    Bbs, Composition, Holding, KillResult, Outgoing, Read, SendResult,
};

use std::sync::{Arc, Mutex, MutexGuard};

use crate::definitions::Binding;
use crate::definitions::parsed_once;

use crate::definitions::Definitions;

use crate::definitions::Diagnostic;

use crate::definitions::Invocation;

use crate::command::definitions_parser::DefinitionsParser;
use crate::command::line::Aside;
use crate::command::line::Collected;
use crate::command::line::LineUi;
use crate::command::stack::CommandStack;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::node::Response;
use crate::session::State;
use crate::session::mode::Next;
use async_trait::async_trait;
use commands::{BbsCommands, BbsContext};
use urf_forward::fbb::sid;
use urf_forward::fbb::sid::Offer;

/// Maximum total body size for user-composed messages (1 MiB).
pub(crate) const MAX_BODY_BYTES: usize = 1024 * 1024;

/// The definitions of the FBB command set.
const BBS: &str = include_str!("definitions/bbs.kdl");

/// The definition of HELP, which is separate because it needs the whole
/// stack.
const OWN: &str = include_str!("definitions/ui.kdl");

parsed_once! {
    /// The BBS definitions, parsed once per process.
    fn bbs_definitions() -> Binding<BbsCommands> = BBS;
}

parsed_once! {
    /// The BBS UI's own definitions, parsed once per process.
    fn own_definitions() -> Definitions = OWN;
}

/// The commands the BBS text UI handles itself, bound from
/// `definitions/ui.kdl`.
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
/// Owns a [`Bbs`] controller, which it shares with the operations on its
/// command stack.  A line is matched against the UI's own commands first,
/// and then against the stack.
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
    pub(crate) fn new(bbs: Bbs, auth: userd_client::auth::AuthService, caller: Caller) -> Self {
        let bbs = Arc::new(Mutex::new(bbs));
        let context = BbsContext::new(bbs.clone(), auth);
        let parser = DefinitionsParser::new(bbs_definitions().clone(), context);
        let mut ui = Self {
            bbs,
            own: own_definitions().clone(),
            stack: CommandStack::new(vec![Box::new(parser)]),
            collect: None,
            caller,
            stage: Stage::Greeting,
        };
        if ui.bbs().is_sysop() {
            ui.push_sysop_commands();
        }
        ui
    }

    fn push_sysop_commands(&mut self) {
        let sysop = DefinitionsParser::new(sysop::definitions().clone(), self.bbs.clone());
        self.stack.push_front(Box::new(sysop));
    }

    fn admit_sysop_once_proved(&mut self, session: &crate::session::State) {
        if session.proven.sysop() && !self.bbs().is_sysop() {
            self.bbs().admit_sysop();
            self.push_sysop_commands();
        }
    }

    fn bbs(&self) -> MutexGuard<'_, Bbs> {
        self.bbs.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn offer(&self) -> Offer {
        self.caller.offer()
    }

    /// Generate the BBS prompt.  For a forwarding partner it is a whole
    /// line ending in `>`, because a LinBPQ forwarding partner waits for
    /// one before proposing.
    pub(crate) fn prompt(&self) -> String {
        match self.caller {
            Caller::ForwardingPartner(_) => format!("{} BBS>\n", self.bbs().call()),
            Caller::User => format!("{} BBS> ", self.bbs().call()),
        }
    }

    /// Generate a welcome message for the user.
    ///
    /// It begins with our SID line, which tells the remote that we support
    /// FBB forwarding.  A remote that answers with its own SID starts
    /// forwarding.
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
        session: &mut crate::session::State,
    ) -> Vec<Response> {
        self.admit_sysop_once_proved(session);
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
        if crate::session::mode::is_bye(line) {
            return vec![Response::Back];
        }
        match self.own.resolve(line) {
            Ok(bound) => match BbsUiCommands::bind(&bound.verb.bind, &bound) {
                Ok(BbsUiCommands::Help(None)) => self.help(),
                Ok(BbsUiCommands::Help(Some(word))) => vec![Response::Output(
                    crate::command::stack::help_on(&word, &self.own, &self.stack),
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
        vec![Response::Output(crate::command::stack::format_help(&entries))]
    }

    pub(crate) async fn store_message(
        &mut self,
        composition: &Composition,
        subject: &str,
        body: &str,
    ) -> Vec<Response> {
        let (operator, stored, forward) = {
            let bbs = self.bbs();
            (
                *bbs.operator(),
                bbs.store(Outgoing::text(composition.kind, composition.dst.clone(), subject, body)),
                bbs.forward(),
            )
        };
        match stored {
            Ok(result) => {
                if let Err(e) = forward.route_pending().await {
                    log::warn!("BBS: message stored but the forward task did not answer: {e}");
                }
                vec![Response::Output(format::format_send_result(&result, &operator))]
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

    const PROGRAM: &'static str = "ubb";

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
