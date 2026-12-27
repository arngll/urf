// SPDX-License-Identifier: ISC

//! The BBS, divided into a model and a view.
//!
//! - **Model**: the message and profile stores
//!   (`messagesd_client::message::Handle` and `userd_client::profile::Handle`).
//! - **Session**: [`Bbs`], which holds the user of one session and the store
//!   handles.
//! - **View**: [`TextUi`], which reads commands from an interactive
//!   session, asks the model for each one on behalf of the user, and renders
//!   the results as text.  The commands are FBB's, and are read from their
//!   definitions.
//!
//! Design: [bbs-mvc](/docs/ubbnode/design/bbs-mvc.md),
//! [command-definitions](/docs/ubbnode/design/command-definitions.md)

pub(crate) mod commands;
mod config;
mod filing;
pub(crate) mod format;
pub(crate) mod mode;
mod session;
pub(crate) mod sysop;
mod traffic;

pub(crate) use config::BbsConfig;
pub(crate) use session::Composition;
use session::{Bbs, SendResult};

use std::collections::VecDeque;

use crate::definitions::Binding;
use crate::definitions::parsed_once;

use crate::definitions::Definitions;

use crate::definitions::Diagnostic;

use crate::definitions::Invocation;

use crate::command::definitions_parser::DefinitionsParser;
use crate::command::eval::Control;
use crate::command::line::Aside;
use crate::command::line::Collected;
use crate::command::line::LineUi;
use crate::command::stack::CommandStack;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::node::Response;
use crate::session::Proven;
use crate::session::State;
use crate::session::mode::Next;
use async_trait::async_trait;
use bstr::{BStr, BString, ByteSlice};
use commands::{BbsCommands, BbsContext};
use messagesd_client::forward::Decision;
use urf_forward::fbb::proposal;
use urf_forward::fbb::sid;
use urf_forward::fbb::sid::Offer;
use urf_forward::mbl;
use urf_forward::session::can_transfer;
use urf_mail::{Caller, message};
use urf_term::{LINE_TOO_LONG, MAX_LINE};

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
    Help(Option<BString>),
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
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

enum Incoming {
    Composed(Composition),
    Forwarded(proposal::Header),
}

pub(crate) struct Composer {
    message: Incoming,
    subject: Option<message::Subject>,
    lines: Vec<BString>,
    total: usize,
}

impl Composer {
    fn new(composition: Composition) -> Self {
        let subject = composition.subject.clone();
        Self { message: Incoming::Composed(composition), subject, lines: Vec::new(), total: 0 }
    }

    fn forwarded(header: proposal::Header) -> Self {
        Self { message: Incoming::Forwarded(header), subject: None, lines: Vec::new(), total: 0 }
    }
}

const BODY_PROMPT: &str = "Enter message body. /EX to send, /ABORT to cancel.\n";
const NOT_STORED: &str =
    "*** System error: the message was not stored and must be written again.\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Greeting,
    Offered,
    Serving,
}

/// Interactive text UI for BBS sessions.
///
/// Owns a [`Bbs`], and gives a clone of it to the operations on its
/// command stack.  A line is matched against the UI's own commands first,
/// and then against the stack.
pub(crate) struct TextUi {
    bbs: Bbs,
    own: Definitions,
    stack: CommandStack,
    has_sysop_commands: bool,
    collect: VecDeque<Composer>,
    partner: Option<Offer>,
    stage: Stage,
}

impl TextUi {
    pub(crate) fn new(bbs: Bbs, partner: Option<Offer>) -> Self {
        let context = BbsContext::new(bbs.clone());
        let parser = DefinitionsParser::new(bbs_definitions().clone(), context);
        let traffic = DefinitionsParser::new(traffic::definitions().clone(), bbs.clone());
        Self {
            bbs,
            own: own_definitions().clone(),
            stack: CommandStack::new(vec![Box::new(parser), Box::new(traffic)]),
            has_sysop_commands: false,
            collect: VecDeque::new(),
            partner,
            stage: Stage::Greeting,
        }
    }

    fn admit_sysop_once_proved(&mut self, proven: Proven) {
        if proven.sysop() && !self.has_sysop_commands {
            let sysop = DefinitionsParser::new(sysop::definitions().clone(), self.bbs.clone());
            self.stack.push_front(Box::new(sysop));
            self.has_sysop_commands = true;
        }
    }

    pub(crate) fn offer(&self) -> Offer {
        self.partner.unwrap_or_else(|| Offer::to(None))
    }

    /// Generate the BBS prompt.  For a forwarding partner it is a whole
    /// line ending in `>`, because a LinBPQ forwarding partner waits for
    /// one before proposing.
    pub(crate) fn prompt(&self) -> String {
        match self.partner {
            Some(_) => format!("{} BBS>\n", self.bbs.user()),
            None => format!("{} BBS> ", self.bbs.user()),
        }
    }

    /// Generate a welcome message for the user.
    ///
    /// It begins with our SID line, which tells the remote that we support
    /// FBB forwarding.  A remote that answers with its own SID starts
    /// forwarding.
    pub(crate) async fn welcome(&self, proven: Proven) -> String {
        let sid = self.offer().sid.line();
        let bbs = &self.bbs;
        let sysop = if proven.sysop() { " [Sysop]" } else { "" };
        let messages = &bbs.mail.messages;
        let counts = tokio::try_join!(messages.message_count(), messages.count_new_for(bbs.user()));
        let waiting = match counts {
            Ok((1, new)) => format!("1 message, {new} new for you.\n"),
            Ok((total, new)) => format!("{total} messages, {new} new for you.\n"),
            Err(e) => commands::store_error(&e).line().to_string(),
        };
        format!("{sid}\nWelcome to the BBS, {}{sysop}.\n{waiting}", bbs.user())
    }

    pub(crate) async fn process_line(
        &mut self,
        line: impl AsRef<[u8]>,
        session: &mut crate::session::State,
    ) -> Vec<Response> {
        self.admit_sysop_once_proved(session.proven);
        if self.stack.defining() {
            return self.stack.dispatch(line, session).await;
        }
        let line = line.as_ref().trim_ascii().as_bstr();
        if self.stage == Stage::Offered {
            self.stage = Stage::Serving;
            if let Some(theirs) = sid::parse_sid(line) {
                if self.partner.is_some_and(|offer| !can_transfer(offer.sid, theirs)) {
                    log::info!("BBS {}: remote sent SID, forwards as text: {line:?}", session.id);
                    return Vec::new();
                }
                log::info!("BBS {}: remote sent SID, entering FBB relay: {line:?}", session.id);
                return vec![Response::Transition(Next::FbbRelay {
                    partner: self.partner,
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
        if self.partner.is_some() {
            match mbl::parse_send_line(line) {
                Some(Ok(header)) => return self.answer_send_line(header, session).await,
                Some(Err(malformed)) => {
                    log::warn!("BBS {}: refused {line:?}: {malformed}", session.id);
                    return vec![Response::Output(format!("NO - {malformed}\n").into())];
                }
                None => {}
            }
            if line.eq_ignore_ascii_case(b"F>") {
                return vec![Response::Disconnect];
            }
        }
        match self.own.resolve(line) {
            Ok(bound) => match BbsUiCommands::bind(&bound.verb.bind, &bound) {
                Ok(BbsUiCommands::Help(None)) => self.help(),
                Ok(BbsUiCommands::Help(Some(word))) => vec![Response::Output(
                    crate::command::stack::help_on(word.as_ref(), &self.own, &self.stack),
                )],
                Err(shown) => vec![Response::Output(shown.line())],
            },
            Err(Diagnostic::Unknown(_)) => {
                let steps = self.stack.run(line, session).await;
                for evaluated in steps.iter().flatten() {
                    if let Control::Compose(composition) = &evaluated.control {
                        self.collect.push_back(Composer::new(Composition::clone(composition)));
                    }
                }
                steps.into_iter().flat_map(crate::command::stack::print).collect()
            }
            Err(shown) => vec![Response::Output(shown.line())],
        }
    }

    fn help(&self) -> Vec<Response> {
        let mut entries = self.own.help();
        entries.extend(self.stack.help_entries());
        vec![Response::Output(crate::command::stack::format_help(&entries).into())]
    }

    async fn answer_send_line(
        &mut self,
        header: proposal::Header,
        session: &State,
    ) -> Vec<Response> {
        match self.bbs.decide(session.caller(), &header).await {
            Ok(Decision::Accept) => {
                self.collect.push_back(Composer::forwarded(header));
                Vec::new()
            }
            Ok(Decision::KnownBid) => vec![Response::Output("NO - BID\n".into())],
            Ok(Decision::Filtered) => vec![Response::Output("NO - REJECTED\n".into())],
            Ok(Decision::Defer) => {
                log::warn!("BBS {}: cannot tell whether {:?} is known", session.id, header.bid);
                vec![Response::Disconnect]
            }
            Err(e) => {
                log::error!("BBS {}: asking about {:?}: {e}", session.id, header.bid);
                vec![Response::Disconnect]
            }
        }
    }

    async fn store_forwarded(
        &self,
        header: &proposal::Header,
        subject: message::Subject,
        body: Vec<u8>,
        session: &State,
    ) -> Vec<Response> {
        let delivery = header.delivery(subject, body.into());
        match self.bbs.mail.forward.store(session.caller(), delivery, &session.id).await {
            Ok(()) => Vec::new(),
            Err(e) => {
                log::error!("BBS {}: storing {:?}: {e}", session.id, header.bid);
                vec![Response::Disconnect]
            }
        }
    }

    pub(crate) async fn store_message(
        &mut self,
        composition: &Composition,
        subject: impl Into<message::Subject>,
        body: impl Into<bytes::Bytes>,
        caller: Caller,
    ) -> Vec<Response> {
        let dst = composition.dst.clone();
        match self.bbs.store(caller, composition.kind, dst, subject, body).await {
            Ok(result) => vec![Response::Output(format::format_send_result(&result))],
            Err(e) => {
                log::error!("BBS send error: {e}");
                vec![Response::Output(NOT_STORED.into())]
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

    async fn greeting(&mut self, state: &State) -> Option<String> {
        if self.stage != Stage::Greeting {
            return None;
        }
        self.stage = Stage::Offered;
        Some(self.welcome(state.proven).await)
    }

    fn prompt(&self, _state: &State) -> String {
        Self::prompt(self)
    }

    async fn process_line(&mut self, line: &BStr, state: &mut State) -> Vec<Response> {
        Self::process_line(self, line, state).await
    }

    async fn shown(&mut self, name: &message::Name, state: &State) {
        self.bbs.mark_shown(name, self.bbs.requester(state.proven)).await;
    }

    fn to_collect(&mut self) -> Option<Composer> {
        self.collect.pop_front()
    }

    fn begin(&self, composer: &Composer) -> Vec<Response> {
        let asked = match &composer.message {
            Incoming::Forwarded(_) => "OK\n",
            Incoming::Composed(_) if composer.subject.is_some() => BODY_PROMPT,
            Incoming::Composed(_) => "Subject:\n",
        };
        vec![Response::Output(asked.into())]
    }

    async fn collected(
        &mut self,
        composer: &mut Composer,
        line: &BStr,
        state: &mut State,
    ) -> Collected {
        let Some(subject) = &composer.subject else {
            let subject = line.trim_ascii();
            if matches!(composer.message, Incoming::Forwarded(_)) {
                composer.subject = Some(subject.into());
                return Collected::More;
            }
            if subject.is_empty() {
                return Collected::Said(vec![
                    Response::Output("Subject cannot be empty\n".into()),
                    Response::Output("Subject:\n".into()),
                ]);
            }
            composer.subject = Some(subject.into());
            return Collected::Said(vec![Response::Output(BODY_PROMPT.into())]);
        };
        let trimmed = line.trim_ascii();
        if trimmed.eq_ignore_ascii_case(b"/EX") || trimmed == b"\x1A" {
            let body = bstr::join("\n", &composer.lines);
            return Collected::Done(match &composer.message {
                Incoming::Composed(composition) => {
                    self.store_message(composition, subject.clone(), body, state.caller()).await
                }
                Incoming::Forwarded(header) => {
                    self.store_forwarded(header, subject.clone(), body, state).await
                }
            });
        }
        let forwarded = matches!(composer.message, Incoming::Forwarded(_));
        if trimmed.eq_ignore_ascii_case(b"/ABORT") && !forwarded {
            return Collected::Done(vec![Response::Output("Message aborted.\n".into())]);
        }
        composer.total += line.len() + 1;
        if composer.total > MAX_BODY_BYTES {
            return self.too_long(composer, state);
        }
        composer.lines.push(line.to_owned());
        Collected::More
    }

    fn longest_line(&self, composer: &Composer) -> usize {
        if composer.subject.is_some() { MAX_BODY_BYTES } else { MAX_LINE }
    }

    fn too_long(&self, composer: &Composer, state: &State) -> Collected {
        match (&composer.message, &composer.subject) {
            (Incoming::Forwarded(_), _) => {
                log::warn!("BBS {}: a forwarded message is too large", state.id);
                Collected::Done(vec![Response::Disconnect])
            }
            (Incoming::Composed(_), None) => {
                Collected::Said(vec![Response::Output(LINE_TOO_LONG.into())])
            }
            (Incoming::Composed(_), Some(_)) => {
                Collected::Done(vec![Response::Output("Message too large — aborted.\n".into())])
            }
        }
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
