// SPDX-License-Identifier: ISC

//! The node's text UI, which dispatches commands and does no IO.
//!
//! Design: [composable-commands](/docs/ubbnode/design/composable-commands.md)
//!
//! [`TextUi`] holds a [`CommandStack`](crate::command::stack::CommandStack)
//! of parsers, and the handles it needs to authenticate the sysop.
//! [`process_line`](TextUi::process_line) parses an input line and returns
//! a `Vec<Response>`, which the mode's IO loop sends to the user.
//! [`bbs::TextUi`](crate::bbs::TextUi) works the same way.

use std::sync::Arc;

use async_trait::async_trait;
use bstr::{BStr, BString, ByteSlice};
use tokio::sync::broadcast;

use crate::command::line::Aside;
use crate::command::line::Collected;
use crate::command::line::LineUi;
pub(crate) use crate::command::line::Response;
use crate::session::Proven;
use crate::session::State;
use urf::monitor::wire::Event;
use urf::station;
use urf_mail::octets;
use userd_client::auth::{FailedLogins, Roles};
use userd_client::{delay_refusal, unless_answered};

/// The text UI's own commands: HELP and ?, which need the whole stack,
/// and PASSWORD, which changes the UI's state.
const OWN: &str = include_str!("definitions/ui.kdl");

crate::definitions::parsed_once! {
    /// The text UI's own definitions, parsed once per process.
    fn own_definitions() -> crate::definitions::Definitions = OWN;
}

/// The commands the text UI handles itself, bound from
/// `definitions/ui.kdl`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum UiCommands {
    Help(Option<BString>),
    Names(Option<BString>),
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
            other => Err(crate::definitions::Diagnostic::unknown(other)),
        }
    }
}

pub(crate) enum Asked {
    Code,
    Proof(userd_client::auth::Challenge),
}

impl Asked {
    async fn of(
        auth: &userd_client::auth::AuthService,
        operator: &station::Callsign,
    ) -> Result<Option<Self>, userd_client::Error> {
        if auth.describe(operator).await?.has_totp {
            return Ok(Some(Self::Code));
        }
        Ok(auth.challenge(operator).await?.map(Self::Proof))
    }
}

async fn refuse(session: &mut State, refusal: &str) -> Vec<Response> {
    let next = delay_refusal(&mut session.failed_logins).await;
    session.touch();
    let mut said = vec![Response::Output(refusal.into())];
    if next.is_break() {
        said.push(Response::Disconnect);
    }
    said
}

/// Node command text UI.
///
/// Design: [composable-commands](/docs/ubbnode/design/composable-commands.md)
///
/// HELP, ? and PASSWORD are handled here.  All other commands are
/// dispatched through the stack.
pub(crate) struct TextUi {
    auth: userd_client::auth::AuthService,
    sysop: super::sysop_commands::SysopHandles,
    stack: crate::command::stack::CommandStack,
    own: crate::definitions::Definitions,
    collect: Option<Asked>,
    greeting: Option<String>,
    monitor: broadcast::Sender<Event>,
    packet: Arc<urf::packetd::Protocol>,
    /// The monitor subscription, held while the session's LISTEN
    /// names any port.
    heard: Option<broadcast::Receiver<Event>>,
}

impl TextUi {
    /// Create a text UI that dispatches to `stack`.
    pub(crate) fn new(
        auth: userd_client::auth::AuthService,
        sysop: super::sysop_commands::SysopHandles,
        stack: crate::command::stack::CommandStack,
        greeting: Option<String>,
        monitor: broadcast::Sender<Event>,
        packet: Arc<urf::packetd::Protocol>,
    ) -> Self {
        Self {
            auth,
            sysop,
            own: own_definitions().clone(),
            stack,
            collect: None,
            greeting,
            monitor,
            packet,
            heard: None,
        }
    }

    /// Parse and dispatch a single command line, and return the responses
    /// for the mode to send.
    ///
    /// The commands that change only this session (LISTEN, PACLEN,
    /// IDLETIME) modify `session` directly.
    pub(crate) async fn process_line(
        &mut self,
        line: impl AsRef<[u8]>,
        session: &mut State,
    ) -> Vec<Response> {
        if self.stack.defining() {
            return self.stack.dispatch(line, session).await;
        }
        self.dispatch_normal(line.as_ref(), session).await
    }

    pub(crate) async fn proving(
        &mut self,
        line: &BStr,
        session: &mut State,
        asked: &Asked,
    ) -> Vec<Response> {
        match asked {
            Asked::Code => self.verify_code(line, session).await,
            Asked::Proof(challenge) => self.verify_proof(line, session, challenge.token).await,
        }
    }

    /// Dispatch a line when no macro is being defined.
    async fn dispatch_normal(&mut self, line: &[u8], session: &mut State) -> Vec<Response> {
        let trimmed = line.trim_ascii();
        if trimmed.is_empty() {
            return Vec::new();
        }

        // PASSWORD is handled here because its challenge and response
        // change the UI's state.  HELP and ? are handled here because they
        // need the help entries of every parser on the stack.
        use crate::definitions::bind::Bound;
        match self.own.resolve(trimmed) {
            Ok(bound) => match UiCommands::bind(&bound.verb.bind, &bound) {
                Ok(UiCommands::Password) => return self.handle_password(session).await,
                Ok(UiCommands::Help(None)) => return self.format_help(),
                Ok(UiCommands::Names(None)) => return self.format_names(),
                Ok(UiCommands::Help(Some(word)) | UiCommands::Names(Some(word))) => {
                    let said =
                        crate::command::stack::help_on(word.as_ref(), &self.own, &self.stack);
                    return vec![Response::Output(said)];
                }
                Err(shown) => {
                    return vec![Response::Output(shown.line())];
                }
            },
            Err(crate::definitions::Diagnostic::Unknown(_)) => {}
            Err(shown) => return vec![Response::Output(shown.line())],
        }

        self.stack.dispatch(trimmed, session).await
    }

    /// Format the help for every command on the stack, by category.
    fn format_help(&self) -> Vec<Response> {
        let mut entries = self.own.help();
        entries.extend(self.stack.help_entries());
        let text = crate::command::stack::format_help(&entries);
        vec![Response::Output(text.into())]
    }

    fn format_names(&self) -> Vec<Response> {
        let mut names = self.stack.names();
        names.extend(
            self.own.commands().iter().filter(|c| c.bind != "names").map(|c| c.name.clone()),
        );
        vec![Response::Output(crate::command::stack::format_names(names).into())]
    }

    /// Handle the PASSWORD command, with which the caller proves who they
    /// are.
    async fn handle_password(&mut self, session: &State) -> Vec<Response> {
        let id = session.id;
        let asked = match unless_answered(id, Asked::of(&self.auth, id.operator())).await {
            Ok(Some(asked)) => asked,
            Ok(None) => {
                return vec![Response::Output(format!("{id} has nothing to prove with\n").into())];
            }
            Err(unanswered) => return vec![Response::Output(format!("{unanswered}\n").into())],
        };
        let line = match &asked {
            Asked::Code => "TOTP\n".to_owned(),
            Asked::Proof(challenge) => {
                format!("SRP {} {}\n", hex::encode(&challenge.salt), hex::encode(&challenge.b_pub))
            }
        };
        self.collect = Some(asked);
        vec![Response::Output(line.into())]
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

    /// Check the caller's answer to the SRP challenge.
    async fn verify_proof(
        &mut self,
        line: &BStr,
        session: &mut State,
        token: userd_client::auth::Token,
    ) -> Vec<Response> {
        let offered = line
            .trim_ascii()
            .split_once_str(b" ")
            .and_then(|(a_pub, m1)| Some((hex::decode(a_pub).ok()?, hex::decode(m1).ok()?)));
        let proven = match offered {
            Some((a_pub, m1)) => {
                let checked = self.auth.check_proof(token, &a_pub, &m1);
                match unless_answered(session.id, checked).await {
                    Ok(proven) => proven,
                    Err(unanswered) => {
                        return vec![Response::Output(format!("{unanswered}\n").into())];
                    }
                }
            }
            None => None,
        };
        let Some(proven) = proven else {
            return refuse(session, "SRP FAIL\n").await;
        };
        let accepted = format!("SRP OK {}\n", hex::encode(&proven.server_proof));
        self.admit(session, accepted, proven.roles)
    }

    async fn verify_code(&mut self, line: &BStr, session: &mut State) -> Vec<Response> {
        let Some(code) = octets::parse(line.trim_ascii()) else {
            return refuse(session, "TOTP FAIL\n").await;
        };
        let checked = self.auth.check_code(session.id.operator(), code);
        match unless_answered(session.id, checked).await {
            Ok(Some(login)) => self.admit(session, "TOTP OK\n".into(), login.roles),
            Ok(None) => refuse(session, "TOTP FAIL\n").await,
            Err(unanswered) => vec![Response::Output(format!("{unanswered}\n").into())],
        }
    }

    /// If the caller is the sysop, this pushes the sysop's definitions onto
    /// the front of the command stack, so that the sysop's commands are
    /// only available after authentication.
    fn admit(&mut self, session: &mut State, accepted: String, roles: Roles) -> Vec<Response> {
        let mut said = vec![Response::Output(accepted.into())];
        session.failed_logins = FailedLogins::default();
        let admitted = session.proven.sysop();
        session.proven = Proven::Callsign(roles);
        if session.proven.sysop() {
            if !admitted {
                self.admit_sysop();
            }
            said.push(Response::Output("Ok\n".into()));
        }
        said
    }

    /// The text LISTEN shows for a heard frame, or `None` if the session
    /// does not listen to the port it was heard on or is on the link or
    /// the circuit the frame belongs to.
    fn listened(packet: &urf::packetd::Protocol, event: &Event, state: &State) -> Option<String> {
        let Event::Observed(seen) = event else {
            return None;
        };
        let decoded = urf::monitor::DecodedFrame::read(seen)?;
        let num = urf::transport::numbered(&packet.ports(), &seen.port)?;
        if !state.listen.contains(num) || state.is_carried_in(seen) {
            return None;
        }
        Some(format!("{}\n", decoded.full_text))
    }
}

#[async_trait]
impl LineUi for TextUi {
    type Collect = Asked;

    fn stack(&self) -> &crate::command::stack::CommandStack {
        &self.stack
    }

    async fn greeting(&mut self, _state: &State) -> Option<String> {
        self.greeting.take()
    }

    fn prompt(&self, state: &State) -> String {
        state.prompt()
    }

    async fn process_line(&mut self, line: &BStr, state: &mut State) -> Vec<Response> {
        Self::process_line(self, line, state).await
    }

    fn to_collect(&mut self) -> Option<Self::Collect> {
        self.collect.take()
    }

    fn begin(&self, _asked: &Self::Collect) -> Vec<Response> {
        Vec::new()
    }

    async fn collected(
        &mut self,
        asked: &mut Self::Collect,
        line: &BStr,
        state: &mut State,
    ) -> Collected {
        Collected::Done(self.proving(line, state, asked).await)
    }

    async fn aside(&mut self, state: &State) -> Aside {
        if state.listen.is_empty() {
            self.heard = None;
            return std::future::pending().await;
        }
        let heard = self.heard.get_or_insert_with(|| self.monitor.subscribe());
        loop {
            match heard.recv().await {
                Ok(event) => {
                    if let Some(text) = Self::listened(&self.packet, &event, state) {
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

#[cfg(test)]
mod tests;
