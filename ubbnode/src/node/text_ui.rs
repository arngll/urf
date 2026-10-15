// SPDX-License-Identifier: ISC

//! Node text UI: sans-IO command dispatch layer.
//!
//! Design: [composable-commands](/docs/ubbnode/design/composable-commands.md)
//!
//! [`TextUi`] holds decomposed handles (for sysop authentication)
//! and a [`CommandStack`](crate::command::stack::CommandStack) of composable
//! parsers.  The [`process_line`](TextUi::process_line) entry point
//! parses each input line and returns `Vec<Response>` — the mode's
//! IO loop sends each response to the user without the TextUi knowing
//! how IO works.
//!
//! This is the same pattern as [`bbs::TextUi`](crate::bbs::TextUi).

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use tokio::sync::broadcast;

use crate::command::line::Aside;
use crate::command::line::Collected;
use crate::command::line::LineUi;
pub(crate) use crate::command::line::Response;
use crate::session::Proven;
use crate::session::State;
use urf::monitor::MonitorFrame;
use urf::transport::Connector;

// ── TextUi ───────────────────────────────────────────────────────

/// The text UI's own commands: HELP and ?, which need the whole stack,
/// and PASSWORD, which changes the UI's state.
const OWN: &str = include_str!("definitions/ui.kdl");

/// The text UI's own definitions, parsed once for the binary.
fn own_definitions() -> &'static crate::definitions::Definitions {
    static PARSED: LazyLock<crate::definitions::Definitions> = LazyLock::new(|| {
        crate::definitions::Definitions::parse(OWN)
            .expect("the text UI's definitions are checked by their test")
    });
    &PARSED
}

/// What the text UI does itself, bound from `definitions/ui.kdl`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum UiCommands {
    Help(Option<String>),
    Names(Option<String>),
    Password,
}

const COMMAND: &[crate::definitions::bind::Reads] =
    &[crate::definitions::bind::Reads::optional("command", crate::definitions::ValueType::Word)];

impl crate::definitions::bind::Bound for UiCommands {
    const NAME: &'static str = "UiCommands";

    fn signatures() -> &'static [crate::definitions::bind::Signature] {
        use crate::definitions::bind::Signature;
        &[
            Signature { operation: "help", params: COMMAND, quals: &[] },
            Signature { operation: "names", params: COMMAND, quals: &[] },
            Signature { operation: "password", params: &[], quals: &[] },
        ]
    }

    fn bind(
        operation: &str,
        bound: &crate::definitions::Invocation<'_>,
    ) -> Result<Self, crate::definitions::Diagnostic> {
        match operation {
            "help" => Ok(Self::Help(bound.word_opt("command")?)),
            "names" => Ok(Self::Names(bound.word_opt("command")?)),
            "password" => Ok(Self::Password),
            other => Err(crate::definitions::Diagnostic::Unknown(other.to_owned())),
        }
    }
}

/// Node command text UI.
///
/// Design: [composable-commands](/docs/ubbnode/design/composable-commands.md)
///
/// Wraps a [`CommandStack`](crate::command::stack::CommandStack) of composable
/// parsers with decomposed handles for sysop authentication.  Each
/// call to [`process_line`](Self::process_line) parses one line through
/// the stack and returns `Vec<Response>` for the mode to send to IO.
///
/// PASSWORD is handled directly (it modifies `collect`).  All other
/// commands dispatch through the stack.
pub(crate) struct TextUi {
    auth: urf::auth::AuthService,
    sysop: super::sysop_commands::SysopHandles,
    stack: crate::command::stack::CommandStack,
    own: crate::definitions::Definitions,
    collect: Option<urf::identity::Token>,
    greeting: Option<String>,
    monitor: broadcast::Sender<MonitorFrame>,
    connector: Arc<dyn Connector>,
    /// The monitor subscription, held while the session's LISTEN
    /// names any port.
    heard: Option<broadcast::Receiver<MonitorFrame>>,
    decoder: urf::monitor::Decoder,
}

impl TextUi {
    /// Create a new text UI with decomposed handles and a command stack.
    pub(crate) fn new(
        auth: urf::auth::AuthService,
        sysop: super::sysop_commands::SysopHandles,
        stack: crate::command::stack::CommandStack,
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
            decoder: urf::monitor::Decoder::default(),
        }
    }

    /// Parse and dispatch a single command line.
    ///
    /// Returns a vec of responses for the mode to send to IO.
    /// Session-local commands (LISTEN, PACLEN, IDLETIME) modify
    /// `session` state directly.
    pub(crate) async fn process_line(&mut self, line: &str, session: &mut State) -> Vec<Response> {
        if self.stack.defining() {
            return self.stack.dispatch(line, session).await;
        }
        self.dispatch_normal(line, session).await
    }

    pub(crate) async fn proving(
        &mut self,
        line: &str,
        session: &mut State,
        token: urf::identity::Token,
    ) -> Vec<Response> {
        self.verify_proof(line, session, token).await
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
        use crate::definitions::bind::Bound;
        match self.own.resolve(trimmed) {
            Ok(bound) => match UiCommands::bind(&bound.verb.bind, &bound) {
                Ok(UiCommands::Password) => return self.handle_password(session).await,
                Ok(UiCommands::Help(None)) => return self.format_help(),
                Ok(UiCommands::Names(None)) => return self.format_names(),
                Ok(UiCommands::Help(Some(word)) | UiCommands::Names(Some(word))) => {
                    let said = crate::command::stack::help_on(&word, &self.own, &self.stack);
                    return vec![Response::Output(said)];
                }
                Err(shown) => {
                    return vec![Response::Output(format!("{shown}\n"))];
                }
            },
            Err(crate::definitions::Diagnostic::Unknown(_)) => {}
            Err(shown) => return vec![Response::Output(format!("{shown}\n"))],
        }

        // Dispatch through the composable command stack.
        self.stack.dispatch(trimmed, session).await
    }

    /// Format dynamic categorized help from all parsers in the stack.
    fn format_help(&self) -> Vec<Response> {
        let mut entries = self.own.help();
        entries.extend(self.stack.help_entries());
        let text = crate::command::stack::format_help(&entries);
        vec![Response::Output(text)]
    }

    fn format_names(&self) -> Vec<Response> {
        let mut names = self.stack.names();
        names.extend(
            self.own.commands().iter().filter(|c| c.bind != "names").map(|c| c.name.clone()),
        );
        vec![Response::Output(crate::command::stack::format_names(names))]
    }

    /// Handle the PASSWORD command (the caller proves who they are).
    async fn handle_password(&mut self, session: &State) -> Vec<Response> {
        match self.auth.srp_challenge(session.id.operator()) {
            Some(challenge) => {
                let line = format!(
                    "SRP {} {}\n",
                    hex::encode(&challenge.salt),
                    hex::encode(&challenge.b_pub)
                );
                self.collect = Some(challenge.token);
                vec![Response::Output(line)]
            }
            None => {
                vec![Response::Output(format!("{} has nothing to prove with\n", session.id))]
            }
        }
    }

    pub(crate) fn admit_sysop(&mut self) {
        let sysop = crate::command::definitions_parser::DefinitionsParser::<
            super::sysop_commands::SysopCommands,
        >::new(super::sysop_commands::definitions().clone(), self.sysop.clone());
        self.stack.push_front(Box::new(sysop));
        if let Some(aprs) = &self.sysop.aprs {
            let aprs = crate::command::definitions_parser::DefinitionsParser::<
                super::service_commands::AprsSysopCommands,
            >::new(
                super::service_commands::aprs_sysop_definitions().clone(), aprs.clone()
            );
            self.stack.push_front(Box::new(aprs));
        }
    }

    // ── Sysop password ──────────────────────────────────────────

    /// On success, creates the sysop's definitions parser
    /// and pushes it to the front of the command stack — this is the
    /// structural guarantee that sysop commands are only available
    /// after authentication.
    async fn verify_proof(
        &mut self,
        line: &str,
        session: &mut State,
        token: urf::identity::Token,
    ) -> Vec<Response> {
        let offered = line
            .trim()
            .split_once(' ')
            .and_then(|(a_pub, m1)| Some((hex::decode(a_pub).ok()?, hex::decode(m1).ok()?)));
        let proven = match offered {
            Some((a_pub, m1)) => self.auth.finish_srp(token, &a_pub, &m1),
            None => None,
        };
        let Some(proven) = proven else {
            return vec![Response::Output("SRP FAIL\n".into())];
        };
        let mut said =
            vec![Response::Output(format!("SRP OK {}\n", hex::encode(&proven.server_proof)))];
        let sysop = self.auth.is_sysop(session.id.operator());
        let admitted = session.proven.sysop();
        session.proven = if sysop { Proven::Sysop } else { Proven::Callsign };
        if sysop {
            if !admitted {
                self.admit_sysop();
            }
            said.push(Response::Output("Ok\n".into()));
        }
        said
    }

    /// A heard frame as LISTEN shows it, when it was heard on a port
    /// the session listens to.
    fn listened(
        connector: &dyn Connector,
        decoder: &mut urf::monitor::Decoder,
        frame: &MonitorFrame,
        state: &State,
    ) -> Option<String> {
        let decoded = decoder.decode(frame)?;
        let num = urf::transport::numbered(&connector.ports(), &frame.port)?;
        if !state.listen.contains(num) {
            return None;
        }
        Some(format!("{}\n", decoded.full_text))
    }
}

#[async_trait]
impl LineUi for TextUi {
    type Collect = urf::identity::Token;

    const PROGRAM: &'static str = "unode";

    fn stack(&self) -> &crate::command::stack::CommandStack {
        &self.stack
    }

    fn greeting(&mut self) -> Option<String> {
        self.greeting.take()
    }

    fn prompt(&self, state: &State) -> String {
        state.prompt()
    }

    async fn process_line(&mut self, line: &str, state: &mut State) -> Vec<Response> {
        Self::process_line(self, line, state).await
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
                    if let Some(text) =
                        Self::listened(&*self.connector, &mut self.decoder, &frame, state)
                    {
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
mod tests;
