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
//! - **View**: [`TextUi`] — interactive REPL: winnow-based command
//!   parser with direct dispatch to `Bbs` methods, text rendering.
//!
//! Design: [bbs-mvc](/docs/design/bbs-mvc.md)

pub(crate) mod controller;
mod format;
mod lex;
pub(crate) mod mode;

pub use controller::{Bbs, KillResult, MessageContent, Read, SendResult};

use winnow::prelude::*;
use winnow::token::any;

use crate::types::message;

use lex::Token as BbsToken;

/// Maximum total body size for user-composed messages (1 MiB).
const MAX_BODY_BYTES: usize = 1024 * 1024;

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
/// Owns a [`Bbs`] controller. Parses text commands, calls controller
/// methods directly, and formats results as text responses.
pub struct TextUi {
    bbs: Bbs,
    state: State,
    page_size: usize,
}

/// Responses produced by the text UI for the caller to handle.
#[derive(Debug, PartialEq)]
pub enum Response {
    /// Text to send to the user.
    Output(String),
    /// Send the BBS prompt.
    Prompt,
    /// User wants to disconnect entirely.
    Disconnect,
    /// User wants to return to node command mode.
    ReturnToNode,
    /// Enter DIDADIT file transfer mode.
    DidaditTransfer {
        /// Filename for download, or `None` for upload.
        filename: Option<String>,
    },
}

impl TextUi {
    pub fn new(bbs: Bbs) -> Self {
        Self { bbs, state: State::Command, page_size: 20 }
    }

    /// The callsign of the logged-in user.
    pub fn call(&self) -> &str {
        self.bbs.call()
    }

    /// Generate the BBS prompt string: a line ending in `>`, which a
    /// LinBPQ forwarding partner waits for before proposing.
    pub fn prompt(&self) -> String {
        format!("{} BBS>\n", self.bbs.call())
    }

    /// Generate a welcome message for the user.
    ///
    /// Includes our SID line first, so the remote can detect that we
    /// support FBB forwarding and optionally respond with its own SID
    /// to trigger forwarding mode.
    pub fn welcome(&self) -> String {
        let sid = our_sid_line();
        let total = self.bbs.message_count().unwrap_or(0);
        let new_count = self.bbs.count_new().unwrap_or(0);
        let sysop = if self.bbs.is_sysop() { " [Sysop]" } else { "" };
        format!(
            "{sid}\nWelcome to the BBS, {}{sysop}.\n{total} messages, {new_count} new for you.\n",
            self.bbs.call(),
        )
    }

    /// Process one line of input. Returns a Vec of responses.
    pub async fn process_line(&mut self, line: &str) -> Vec<Response> {
        match &self.state {
            State::Command => self.process_command(line),
            State::GettingSubject { .. } => self.process_subject(line),
            State::GettingBody { .. } => self.process_body_line(line).await,
        }
    }

    fn process_command(&mut self, line: &str) -> Vec<Response> {
        let line = line.trim();
        if line.is_empty() {
            return vec![Response::Prompt];
        }

        // Slash-commands bypass the lexer.
        let upper = line.to_ascii_uppercase();
        if upper == "/B" || upper == "/BYE" {
            return vec![Response::ReturnToNode];
        }

        let tokens = lex::lex(line);
        if tokens.is_empty() {
            return vec![Response::Output(format!("Unknown command: {line}\n")), Response::Prompt];
        }

        self.dispatch(&tokens, line)
    }

    /// Winnow-based direct dispatch: match the first token, parse
    /// arguments, call the controller, format the result.
    fn dispatch(&mut self, tokens: &[BbsToken], original: &str) -> Vec<Response> {
        let stream = &mut &tokens[..];
        let Ok(first) = any::<_, winnow::error::ContextError>.parse_next(stream) else {
            return vec![
                Response::Output(format!("Unknown command: {original}\n")),
                Response::Prompt,
            ];
        };

        match first {
            // Navigation / disconnect
            BbsToken::Bye | BbsToken::Quit => vec![Response::Disconnect],
            BbsToken::Help | BbsToken::Question => {
                vec![Response::Output(help_text()), Response::Prompt]
            }

            // Send family
            BbsToken::Send | BbsToken::SendPersonal => {
                self.parse_send(stream, message::Type::Personal)
            }
            BbsToken::SendBulletin => self.parse_send(stream, message::Type::Bulletin),
            BbsToken::SendTraffic => self.parse_send(stream, message::Type::Traffic),

            // Read / Kill
            BbsToken::Read => self.parse_read(stream),
            BbsToken::Kill => self.parse_kill(stream),

            // List family
            BbsToken::ListMine => self.do_list(|bbs| bbs.list_mine()),
            BbsToken::ListNew => self.do_list(|bbs| bbs.list_new()),
            BbsToken::ListBulletins => self.parse_list_bulletins(stream),
            BbsToken::ListTo => self.parse_list_to(stream),
            BbsToken::List => self.parse_list(stream),

            // Profile commands
            BbsToken::Name => {
                self.parse_freeform_profile(original, "Name", |bbs, v| bbs.set_name(v))
            }
            BbsToken::HomeBbs => {
                self.parse_single_arg_profile(stream, "HomeBBS", |bbs, v| bbs.set_homebbs(v))
            }
            BbsToken::Qth => self.parse_freeform_profile(original, "QTH", |bbs, v| bbs.set_qth(v)),
            BbsToken::Zip => self.parse_single_arg_profile(stream, "ZIP", |bbs, v| bbs.set_zip(v)),
            BbsToken::Password => {
                self.parse_freeform_profile(original, "Password", |bbs, v| bbs.set_password(v))
            }
            BbsToken::Profile => match self.bbs.view_profile() {
                Ok(profile) => {
                    vec![Response::Output(format::format_profile(&profile)), Response::Prompt]
                }
                Err(e) => self.store_error(e),
            },

            // DIDADIT file transfer
            BbsToken::DidaditDownload => self.parse_didadit_download(stream),
            BbsToken::DidaditUpload => vec![Response::DidaditTransfer { filename: None }],

            // Unknown
            _ => vec![Response::Output(format!("Unknown command: {original}\n")), Response::Prompt],
        }
    }

    // ── Argument parsers (winnow over BbsToken stream) ──────────────

    /// Parse send arguments: `callsign [@ bbs]`.
    fn parse_send(&mut self, stream: &mut &[BbsToken], msg_type: message::Type) -> Vec<Response> {
        let Some(to) = ident(stream) else {
            let usage = match msg_type {
                message::Type::Personal => "Usage: S[P] <callsign> [@ bbs]\n",
                message::Type::Bulletin => "Usage: SB <category> [@ bbs]\n",
                message::Type::Traffic => "Usage: ST <callsign> [@ bbs]\n",
            };
            return vec![Response::Output(usage.into()), Response::Prompt];
        };

        let at = at_ident(stream).unwrap_or_default();
        self.state = State::GettingSubject { msg_type, to, at };
        vec![Response::Output("Subject:\n".into())]
    }

    /// Parse read arguments: `<message-id>`.
    fn parse_read(&mut self, stream: &mut &[BbsToken]) -> Vec<Response> {
        match message_id(stream) {
            Some(id) => self.do_read(id),
            None => {
                vec![Response::Output("Usage: R[EAD] <message number>\n".into()), Response::Prompt]
            }
        }
    }

    /// Parse kill arguments: `<message-id>`.
    fn parse_kill(&mut self, stream: &mut &[BbsToken]) -> Vec<Response> {
        match message_id(stream) {
            Some(id) => self.do_kill(id),
            None => {
                vec![Response::Output("Usage: K[ILL] <message number>\n".into()), Response::Prompt]
            }
        }
    }

    /// Parse list arguments: `[count]`.
    fn parse_list(&mut self, stream: &mut &[BbsToken]) -> Vec<Response> {
        let limit = number(stream).unwrap_or(self.page_size);
        self.do_list(|bbs| bbs.list_all(limit))
    }

    /// Parse list-bulletins arguments: `[category]`.
    fn parse_list_bulletins(&mut self, stream: &mut &[BbsToken]) -> Vec<Response> {
        let category = ident(stream).unwrap_or_default();
        self.do_list(|bbs| bbs.list_bulletins(&category))
    }

    /// Parse list-to arguments: `<callsign>`.
    fn parse_list_to(&mut self, stream: &mut &[BbsToken]) -> Vec<Response> {
        match ident(stream) {
            Some(call) => self.do_list(|bbs| bbs.list_to(&call)),
            None => vec![Response::Output("Usage: LT <callsign>\n".into()), Response::Prompt],
        }
    }

    /// Parse a profile command that takes freeform multi-word text
    /// (NAME, QTH, PASSWORD).  Extracts the text from the original line to
    /// preserve spacing.
    fn parse_freeform_profile<F>(&mut self, original: &str, label: &str, f: F) -> Vec<Response>
    where
        F: FnOnce(&mut Bbs, &str) -> Result<(), crate::store::StoreError>,
    {
        let rest = strip_command(original);
        if rest.is_empty() {
            let usage = match label {
                "Name" => "Usage: NA[ME] <your name>\n",
                "QTH" => "Usage: QT[H] <your location>\n",
                "Password" => "Usage: PA[SSWORD] <new password>\n",
                _ => "Missing argument.\n",
            };
            return vec![Response::Output(usage.into()), Response::Prompt];
        }
        self.do_profile(|bbs| f(bbs, rest), &format!("{label} updated.\n"))
    }

    /// Parse a profile command that takes a single argument
    /// (HOMEBBS, ZIP).
    fn parse_single_arg_profile<F>(
        &mut self,
        stream: &mut &[BbsToken],
        label: &str,
        f: F,
    ) -> Vec<Response>
    where
        F: FnOnce(&mut Bbs, &str) -> Result<(), crate::store::StoreError>,
    {
        let Some(value) = ident_or_number(stream) else {
            let usage = match label {
                "HomeBBS" => "Usage: HO[MEBBS] <homebbs>\n",
                "ZIP" => "Usage: ZI[P] <postal code>\n",
                _ => "Missing argument.\n",
            };
            return vec![Response::Output(usage.into()), Response::Prompt];
        };
        self.do_profile(|bbs| f(bbs, &value), &format!("{label} updated.\n"))
    }

    /// Parse DIDADIT download arguments: `<filename>`.
    fn parse_didadit_download(&mut self, stream: &mut &[BbsToken]) -> Vec<Response> {
        match ident_or_number(stream) {
            Some(name) => vec![Response::DidaditTransfer { filename: Some(name) }],
            None => vec![Response::Output("Usage: DD <filename>\n".into()), Response::Prompt],
        }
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
            return match self.bbs.store(msg_type, &to, &at, &subject, &body) {
                Ok(result) => {
                    if let Err(e) = self.bbs.forward().route_pending().await {
                        log::warn!("BBS: message stored but the forward task did not answer: {e}");
                    }
                    vec![Response::Output(format::format_send_result(&result)), Response::Prompt]
                }
                Err(e) => self.send_error(e),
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

    // ── Helpers for calling Bbs methods and formatting results ────────

    fn do_read(&mut self, id: message::Id) -> Vec<Response> {
        match self.bbs.read(id) {
            Ok(content) => {
                vec![Response::Output(format::format_message(&content)), Response::Prompt]
            }
            Err(e) => self.store_error(e),
        }
    }

    fn do_kill(&mut self, id: message::Id) -> Vec<Response> {
        match self.bbs.kill(id) {
            Ok(result) => {
                vec![Response::Output(format::format_kill_result(&result)), Response::Prompt]
            }
            Err(e) => self.store_error(e),
        }
    }

    fn do_list<F>(&mut self, f: F) -> Vec<Response>
    where
        F: FnOnce(&mut Bbs) -> Result<Vec<message::Header>, crate::store::StoreError>,
    {
        match f(&mut self.bbs) {
            Ok(headers) => {
                vec![Response::Output(format::format_message_list(&headers)), Response::Prompt]
            }
            Err(e) => self.store_error(e),
        }
    }

    fn do_profile<F>(&mut self, f: F, success_msg: &str) -> Vec<Response>
    where
        F: FnOnce(&mut Bbs) -> Result<(), crate::store::StoreError>,
    {
        match f(&mut self.bbs) {
            Ok(()) => vec![Response::Output(success_msg.into()), Response::Prompt],
            Err(e) => self.store_error(e),
        }
    }

    fn store_error(&self, e: crate::store::StoreError) -> Vec<Response> {
        log::error!("BBS store error: {e}");
        vec![Response::Output("*** System error, please try again.\n".into()), Response::Prompt]
    }

    fn send_error(&self, e: controller::SendError) -> Vec<Response> {
        log::error!("BBS send error: {e}");
        vec![Response::Output("*** System error, please try again.\n".into()), Response::Prompt]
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

// ── Winnow primitives over BbsToken stream ─────────────────────────

/// Consume the next token if it is an [`BbsToken::Ident`], returning
/// the value uppercased.
fn ident(stream: &mut &[BbsToken]) -> Option<String> {
    any::<_, winnow::error::ContextError>
        .verify_map(|t: BbsToken| match t {
            BbsToken::Ident(s) => Some(s.to_ascii_uppercase()),
            _ => None,
        })
        .parse_next(stream)
        .ok()
}

/// Consume the next token if it is a [`BbsToken::Number`].
fn number(stream: &mut &[BbsToken]) -> Option<usize> {
    any::<_, winnow::error::ContextError>
        .verify_map(|t: BbsToken| match t {
            BbsToken::Number(n) => Some(n as usize),
            _ => None,
        })
        .parse_next(stream)
        .ok()
}

/// Consume a number and convert to a [`message::Id`].
fn message_id(stream: &mut &[BbsToken]) -> Option<message::Id> {
    any::<_, winnow::error::ContextError>
        .verify_map(|t: BbsToken| match t {
            BbsToken::Number(n) => Some(message::Id(n)),
            _ => None,
        })
        .parse_next(stream)
        .ok()
}

/// Consume `@ <ident>` and return the uppercased ident.
fn at_ident(stream: &mut &[BbsToken]) -> Option<String> {
    let checkpoint = *stream;
    let ok = any::<_, winnow::error::ContextError>
        .verify(|t: &BbsToken| *t == BbsToken::At)
        .parse_next(stream)
        .is_ok();
    if !ok {
        *stream = checkpoint;
        return None;
    }
    match ident(stream) {
        Some(s) => Some(s),
        None => {
            *stream = checkpoint;
            None
        }
    }
}

/// Consume the next token if it is an [`BbsToken::Ident`] or
/// [`BbsToken::Number`], returning the string representation.
fn ident_or_number(stream: &mut &[BbsToken]) -> Option<String> {
    any::<_, winnow::error::ContextError>
        .verify_map(|t: BbsToken| match t {
            BbsToken::Ident(s) => Some(s),
            BbsToken::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .parse_next(stream)
        .ok()
}

/// Strip the first whitespace-delimited word from a line.
fn strip_command(line: &str) -> &str {
    let line = line.trim();
    line.split_once(|c: char| c.is_ascii_whitespace()).map(|(_, rest)| rest.trim()).unwrap_or("")
}

fn help_text() -> String {
    "BBS Commands:\n\
     \x20 S[P] call [@ bbs]  Send personal message\n\
     \x20 SB cat [@ bbs]     Send bulletin\n\
     \x20 ST call [@ bbs]    Send traffic\n\
     \x20 R[EAD] n           Read message n\n\
     \x20 K[ILL] n           Kill message n\n\
     \x20 L[IST] [n]         List last n messages\n\
     \x20 LM                 List my messages\n\
     \x20 LN                 List new messages\n\
     \x20 LB [cat]           List bulletins\n\
     \x20 LT call            List messages to call\n\
     \x20 NA[ME] name        Set your name\n\
     \x20 HO[MEBBS] bbs      Set home BBS\n\
     \x20 QT[H] location     Set your QTH\n\
     \x20 ZI[P] code         Set postal code\n\
     \x20 PA[SSWORD] pw      Set password\n\
     \x20 PR[OFILE]          View your profile\n\
     \x20 DD file             DIDADIT download\n\
     \x20 DDU                 DIDADIT upload\n\
     \x20 H[ELP]             Show this help\n\
     \x20 B[YE]              Disconnect\n\
     \x20 /B                 Return to node\n"
        .into()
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

    #[tokio::test]
    async fn empty_input_gives_prompt() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("").await;
        assert_eq!(resp, vec![Response::Prompt]);
    }

    #[tokio::test]
    async fn bye_disconnects() {
        let mut ui = make_text_ui();
        assert_eq!(ui.process_line("B").await, vec![Response::Disconnect]);
        let mut ui = make_text_ui();
        assert_eq!(ui.process_line("BYE").await, vec![Response::Disconnect]);
    }

    #[tokio::test]
    async fn slash_b_returns_to_node() {
        let mut ui = make_text_ui();
        assert_eq!(ui.process_line("/B").await, vec![Response::ReturnToNode]);
    }

    #[tokio::test]
    async fn slash_bye_returns_to_node() {
        let mut ui = make_text_ui();
        assert_eq!(ui.process_line("/BYE").await, vec![Response::ReturnToNode]);
    }

    #[tokio::test]
    async fn help_shows_text() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("H").await;
        assert_eq!(resp.len(), 2);
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("BBS Commands:")),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn question_mark_shows_help() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("?").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("BBS Commands:")),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn send_personal_flow() {
        let mut ui = make_text_ui();

        // S VK2DOT
        let resp = ui.process_line("S VK2DOT").await;
        assert!(matches!(resp[0], Response::Output(_)));
        assert_eq!(
            ui.state,
            State::GettingSubject {
                msg_type: message::Type::Personal,
                to: "VK2DOT".into(),
                at: "".into(),
            }
        );

        // Enter subject
        let resp = ui.process_line("Hello there").await;
        assert!(matches!(resp[0], Response::Output(_)));
        match &ui.state {
            State::GettingBody { subject, .. } => assert_eq!(subject, "Hello there"),
            _ => panic!("expected GettingBody"),
        }

        // Enter body lines
        let resp = ui.process_line("Line 1").await;
        assert!(resp.is_empty());
        let resp = ui.process_line("Line 2").await;
        assert!(resp.is_empty());

        // /EX to send — now returns formatted result directly
        let resp = ui.process_line("/EX").await;
        assert_eq!(resp.len(), 2);
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("saved"), "got: {text}"),
            other => panic!("expected Output with 'saved', got {other:?}"),
        }
        assert_eq!(ui.state, State::Command);
    }

    #[tokio::test]
    async fn send_bulletin_flow() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("SB WX @ NOAM").await;
        assert!(matches!(resp[0], Response::Output(_)));
        assert_eq!(
            ui.state,
            State::GettingSubject {
                msg_type: message::Type::Bulletin,
                to: "WX".into(),
                at: "NOAM".into(),
            }
        );
    }

    #[tokio::test]
    async fn send_abort() {
        let mut ui = make_text_ui();
        ui.process_line("S VK2DOT").await;
        ui.process_line("Subject").await;
        ui.process_line("Some text").await;

        let resp = ui.process_line("/ABORT").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("aborted")),
            other => panic!("expected Output, got {other:?}"),
        }
        assert_eq!(ui.state, State::Command);
    }

    #[tokio::test]
    async fn empty_subject_rejected() {
        let mut ui = make_text_ui();
        ui.process_line("S VK2DOT").await;
        let resp = ui.process_line("").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("cannot be empty")),
            other => panic!("expected Output, got {other:?}"),
        }
        assert!(matches!(ui.state, State::GettingSubject { .. }));
    }

    #[tokio::test]
    async fn read_command() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("R 42").await;
        assert_eq!(resp.len(), 2);
        // Message 42 doesn't exist, so we get "not found"
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("not found"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn read_existing_message() {
        let mut ui = make_text_ui();
        // Create a message first
        ui.process_line("S VK2DOT").await;
        ui.process_line("Test subject").await;
        ui.process_line("Test body").await;
        ui.process_line("/EX").await;

        // Read it
        let resp = ui.process_line("R 1").await;
        assert_eq!(resp.len(), 2);
        match &resp[0] {
            Response::Output(text) => {
                assert!(text.contains("Test subject"), "got: {text}");
                assert!(text.contains("Test body"), "got: {text}");
            }
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn read_no_number() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("R").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("Usage")),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn kill_command() {
        let mut ui = make_text_ui();
        // Create a message first
        ui.process_line("S N7LEM").await;
        ui.process_line("Kill test").await;
        ui.process_line("body").await;
        ui.process_line("/EX").await;

        let resp = ui.process_line("K 1").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("killed"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn list_commands() {
        let mut ui = make_text_ui();

        // L — empty list
        let resp = ui.process_line("L").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("No messages"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }

        // Create a message
        ui.process_line("S VK2DOT").await;
        ui.process_line("Test").await;
        ui.process_line("body").await;
        ui.process_line("/EX").await;

        // L — should show the message
        let resp = ui.process_line("L").await;
        match &resp[0] {
            Response::Output(text) => {
                assert!(text.contains("ID"), "got: {text}");
                assert!(text.contains("Test"), "got: {text}");
            }
            other => panic!("expected Output, got {other:?}"),
        }

        // LM — list mine
        let resp = ui.process_line("LM").await;
        assert!(matches!(resp[0], Response::Output(_)));

        // LN — list new
        let resp = ui.process_line("LN").await;
        assert!(matches!(resp[0], Response::Output(_)));

        // LB — list bulletins
        let resp = ui.process_line("LB WX").await;
        assert!(matches!(resp[0], Response::Output(_)));

        // LT — list to
        let resp = ui.process_line("LT VK2DOT").await;
        assert!(matches!(resp[0], Response::Output(_)));
    }

    #[tokio::test]
    async fn unknown_command() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("XYZZY").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("Unknown command")),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn send_no_args() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("S").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("Usage")),
            other => panic!("expected Output, got {other:?}"),
        }
        assert_eq!(ui.state, State::Command);
    }

    #[tokio::test]
    async fn case_insensitive_commands() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("help").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("BBS Commands:")),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn sp_explicit_personal() {
        let mut ui = make_text_ui();
        ui.process_line("SP VK2DOT").await;
        assert!(matches!(
            ui.state,
            State::GettingSubject { msg_type: message::Type::Personal, .. }
        ));
    }

    #[tokio::test]
    async fn name_command() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("NAME John Smith").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("Name updated"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn name_prefix() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("NA Test").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("Name updated"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn name_no_args() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("NAME").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("Usage")),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn homebbs_command() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("HOMEBBS vk2rza.nsw.aus.oc").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("HomeBBS updated"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn homebbs_prefix() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("HO W1AW").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("HomeBBS updated"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn qth_command() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("QTH New York City").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("QTH updated"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn zip_command() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("ZIP 10001").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("ZIP updated"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn password_command() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("PA secret123").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("Password updated"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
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

        let resp = ui.process_line("PASSWORD The quick fox, 2 hops!").await;
        assert_eq!(resp[0], Response::Output("Password updated.\n".into()));
        let verify = |plain: &str| crate::apps::auth::verify_password(&profiles, "N7LEM", plain);
        assert!(verify("The quick fox, 2 hops!").unwrap());
        assert!(!verify("The").unwrap());
        assert!(!verify("the quick fox, 2 hops!").unwrap());

        let resp = ui.process_line("PASSWORD").await;
        assert_eq!(resp[0], Response::Output("Usage: PA[SSWORD] <new password>\n".into()));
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

        let resp = ui.process_line("R 1").await;
        assert_eq!(resp[0], Response::Output("Not authorized to read this message.\n".into()));
        let resp = ui.process_line("R 2").await;
        assert_eq!(resp[0], Response::Output("Message not found.\n".into()));
    }

    #[tokio::test]
    async fn profile_view() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("PR").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("Call:"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn profile_full_prefix() {
        let mut ui = make_text_ui();
        let resp = ui.process_line("PROFILE").await;
        match &resp[0] {
            Response::Output(text) => assert!(text.contains("Call:"), "got: {text}"),
            other => panic!("expected Output, got {other:?}"),
        }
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

#[cfg(test)]
mod defined {
    use crate::apps::command::definitions::Definitions;

    const BBS: &str = include_str!("definitions/bbs.kdl");
    const OWN: &str = include_str!("definitions/ui.kdl");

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
}
