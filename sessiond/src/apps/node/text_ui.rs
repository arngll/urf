// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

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
//! The winnow parser does **direct dispatch**: when it recognizes a
//! command token it immediately calls the controller method, formats
//! the result, and pushes responses.  No intermediate `Command` enum.
//!
//! This is the same pattern as [`bbs::TextUi`](crate::apps::bbs::TextUi).

use winnow::combinator::opt;
use winnow::error::{ErrMode, ParserError};
use winnow::prelude::*;
use winnow::token::{any, one_of};

use crate::apps::command;
use crate::types::{port, rose, station};

use tokio::sync::broadcast;

use crate::core::monitor::MonitorFrame;
use crate::core::services::forward::ForwardHandle;

use super::lex::{self, Token};
use crate::apps::session::State;
use crate::apps::session::mode::Next;

// ── ConnectTarget ───────────────────────────────────────────────────────

/// Parsed target for the CONNECT command.
///
/// Discriminates between L2 (port-based AX.25), NET/ROM (L4 circuit)
/// and ROSE (X.121) connections at parse time, so downstream code
/// receives typed data rather than raw strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConnectTarget {
    /// `C <callsign>` — a NET/ROM circuit; the engine routes it.
    Netrom { dst: station::Id },
    /// `C <port> <callsign> [VIA ...]` — an AX.25 link on one port.
    Ax25 { port: port::Num, dst: station::Id, via: Vec<station::Id> },
    /// `C <x121> [<callsign>]` — a ROSE circuit; the engine routes it.
    Rose { dst: rose::Address, called: Option<station::Id> },
}

const CONNECT_USAGE: &str = "Usage: CONNECT <callsign>\n\
                             Usage: CONNECT <port> <callsign> [VIA <digi>,...]\n\
                             Usage: CONNECT <x121> [<callsign>]";

// ── Response ─────────────────────────────────────────────────────────

/// Responses produced by the node text UI for the caller to handle.
#[derive(Debug, PartialEq)]
pub enum Response {
    /// Text to send to the user.
    Output(String),
    /// Re-display the node command prompt.
    Prompt,
    /// End the session (BYE / QUIT).
    Disconnect,
    /// Switch to another session mode.
    Transition(Next),
}

// ── Parse infrastructure ─────────────────────────────────────────────

/// Inline argument-parse error.
#[derive(Debug, Clone)]
pub(crate) struct ParseError {
    message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Token stream type alias for winnow parsers.
pub(crate) type Stream<'a> = &'a [Token];

impl<'a> ParserError<Stream<'a>> for ParseError {
    type Inner = Self;

    fn from_input(_input: &Stream<'a>) -> Self {
        ParseError { message: "unexpected token".into() }
    }

    fn into_inner(self) -> Result<Self::Inner, Self> {
        Ok(self)
    }
}

/// Creates a committed (Cut) error with the given message.
pub(crate) fn usage(msg: impl Into<String>) -> ErrMode<ParseError> {
    ErrMode::Cut(ParseError { message: msg.into() })
}

/// Promotes a `Backtrack` error to a `Cut` error with a custom message.
///
/// Existing `Cut` errors pass through unchanged, preserving their
/// more specific context (e.g. "invalid port number: 999").
pub(crate) fn require<T>(
    result: ModalResult<T, ParseError>,
    msg: &str,
) -> ModalResult<T, ParseError> {
    result.map_err(|e| match e {
        ErrMode::Backtrack(_) => usage(msg),
        cut => cut,
    })
}

// ── Winnow primitives ───────────────────────────────────────────────

pub(crate) fn digits(input: &mut Stream<'_>) -> ModalResult<String, ParseError> {
    any.verify_map(|t: Token| match t {
        Token::Digits(d) => Some(d),
        _ => None,
    })
    .parse_next(input)
}

/// Consumes a number token and validates it as a [`port::Num`].
pub(crate) fn port_num(input: &mut Stream<'_>) -> ModalResult<port::Num, ParseError> {
    let s = digits.parse_next(input)?;
    s.parse::<port::Num>().map_err(|_| usage(format!("invalid port number: {s}")))
}

/// Consumes a number token and validates it as a `u16`.
pub(crate) fn u16_value(input: &mut Stream<'_>) -> ModalResult<u16, ParseError> {
    let s = digits.parse_next(input)?;
    s.parse::<u16>().map_err(|_| usage(format!("value too large: {s}")))
}

/// Consumes any token that has a string representation and returns it
/// uppercased.
pub(crate) fn ident(input: &mut Stream<'_>) -> ModalResult<String, ParseError> {
    any.verify_map(|t: Token| t.to_ident().map(|s| s.to_ascii_uppercase())).parse_next(input)
}

// ── Token matchers ───────────────────────────────────────────────────

pub(crate) fn is_via(t: Token) -> bool {
    t == Token::Via
}
pub(crate) fn is_off(t: Token) -> bool {
    t == Token::Off
}
pub(crate) fn is_comma(t: Token) -> bool {
    t == Token::Comma
}

// ── Text extraction ──────────────────────────────────────────────────

/// Extract text after the first whitespace-delimited word.
///
/// Used for commands that take free-form text (WP, APRS, RADIO) to
/// preserve the original casing and spacing.
pub(crate) fn freeform_text(original: &str) -> String {
    original
        .split_once(|c: char| c.is_ascii_whitespace())
        .map_or(String::new(), |(_, rest)| rest.trim().to_string())
}

// ── Inline argument parsers ──────────────────────────────────────────

/// Parse a callsign token as a [`station::Id`].
fn parse_station_id(input: &mut Stream<'_>, ctx: &str) -> ModalResult<station::Id, ParseError> {
    let raw = ident(input).map_err(|e| match e {
        ErrMode::Backtrack(_) => usage(format!("{ctx}: expected callsign")),
        other => other,
    })?;
    station::Id::parse(&raw).map_err(|e| usage(format!("{ctx}: bad callsign '{raw}': {e}")))
}

/// Parse an optional `VIA <digi>,...` path into parsed [`station::Id`]s.
fn parse_via(input: &mut Stream<'_>) -> ModalResult<Vec<station::Id>, ParseError> {
    if opt(one_of(is_via)).parse_next(input)?.is_none() {
        return Ok(vec![]);
    }
    let mut digis = Vec::new();
    while !input.is_empty() {
        if opt(one_of(is_comma)).parse_next(input)?.is_some() {
            continue;
        }
        digis.push(parse_station_id(input, "CONNECT VIA")?);
    }
    Ok(digis)
}

/// Parse CONNECT arguments into a typed [`ConnectTarget`].
///
/// Syntax:
/// - `<callsign>` — a NET/ROM circuit; the engine routes it
/// - `<port> <callsign> [VIA <digi>,...]` — an AX.25 link
/// - `<x121> [<callsign>]` — a ROSE circuit; the engine routes it
///
/// Discriminates on the first token: a run of ten digits is an X.121
/// address and takes at most a callsign after it; a shorter run is a port
/// number (1–65535) and the second token is the destination callsign;
/// a longer run is neither.  Digipeaters route AX.25 frames, so
/// naming them without a port is a usage error rather than a
/// silently ignored path.
pub(crate) fn parse_connect(input: &mut Stream<'_>) -> ModalResult<ConnectTarget, ParseError> {
    if let Some(d) = opt(digits).parse_next(input)? {
        return match rose::Address::parse(&d) {
            Ok(dst) => {
                let called = match opt(ident).parse_next(input)? {
                    Some(raw) => Some(
                        station::Id::parse(&raw)
                            .map_err(|e| usage(format!("CONNECT: bad callsign '{raw}': {e}")))?,
                    ),
                    None => None,
                };
                if !input.is_empty() {
                    return Err(usage(CONNECT_USAGE));
                }
                Ok(ConnectTarget::Rose { dst, called })
            }
            Err(_) => {
                let port = if d.len() < rose::DIGITS { d.parse::<port::Num>().ok() } else { None };
                let port = port.ok_or_else(|| {
                    usage(format!(
                        "CONNECT: {d} is not a port (1-65535) or an X.121 address (10 digits)"
                    ))
                })?;
                let dst = parse_station_id(input, "CONNECT")?;
                let via = parse_via(input)?;
                Ok(ConnectTarget::Ax25 { port, dst, via })
            }
        };
    }

    // NET/ROM syntax: first token is a callsign.
    let dst_raw = require(ident(input), CONNECT_USAGE)?;
    let dst = station::Id::parse(&dst_raw)
        .map_err(|e| usage(format!("CONNECT: bad callsign '{dst_raw}': {e}")))?;
    if !parse_via(input)?.is_empty() {
        return Err(usage(
            "CONNECT: digipeaters need a port: CONNECT <port> <callsign> VIA <digi>,...",
        ));
    }
    Ok(ConnectTarget::Netrom { dst })
}

/// Parse LISTEN arguments: `[OFF | 0 | <port>,...]`.
pub(crate) fn parse_listen(input: &mut Stream<'_>) -> ModalResult<command::ListenArgs, ParseError> {
    if input.is_empty() {
        return Ok(command::ListenArgs::Show);
    }

    if opt(one_of(is_off)).parse_next(input)?.is_some() {
        return Ok(command::ListenArgs::Off);
    }

    // LISTEN 0 (zero means off).
    if matches!(*input, [Token::Digits(d)] if d.bytes().all(|b| b == b'0')) {
        *input = &[];
        return Ok(command::ListenArgs::Off);
    }

    let mut ports = Vec::new();
    while !input.is_empty() {
        if opt(one_of(is_comma)).parse_next(input)?.is_some() {
            continue;
        }
        let p = port_num(input).map_err(|e| match e {
            ErrMode::Backtrack(_) => usage("LISTEN: expected port number"),
            other => other,
        })?;
        ports.push(p);
    }

    if ports.is_empty() {
        return Ok(command::ListenArgs::Show);
    }

    Ok(command::ListenArgs::Ports(ports))
}

/// Parse PACLEN arguments: `[<value>]`.
pub(crate) fn parse_paclen(input: &mut Stream<'_>) -> ModalResult<command::PaclenArgs, ParseError> {
    match opt(u16_value).parse_next(input)? {
        Some(n) => Ok(command::PaclenArgs::Set(n)),
        None => Ok(command::PaclenArgs::Show),
    }
}

/// Parse IDLETIME arguments: `[<value>]`.
pub(crate) fn parse_idletime(
    input: &mut Stream<'_>,
) -> ModalResult<command::IdleTimeArgs, ParseError> {
    match opt(u16_value).parse_next(input)? {
        Some(n) => Ok(command::IdleTimeArgs::Set(n)),
        None => Ok(command::IdleTimeArgs::Show),
    }
}

// ── TextUi ───────────────────────────────────────────────────────

/// Internal state for multi-step interactions.
enum UiState {
    /// Normal command dispatch.
    Normal,
    /// Waiting for sysop password response.
    AwaitingSysopPassword(Vec<usize>),
    /// Between `def name` and its `end`.
    Defining(Box<crate::apps::command::macros::Definition>),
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
    /// Decomposed handles for sysop challenge/password and parser construction.
    config: &'static station::Config,
    hadr: crate::store::hadr::Handle,
    monitor_tx: broadcast::Sender<MonitorFrame>,
    forward: Option<ForwardHandle>,
    monitor_file_cancel:
        std::sync::Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>,
    stack: super::command::CommandStack,
    macros: std::sync::Arc<std::sync::Mutex<crate::apps::command::macros::Macros>>,
    ui_state: UiState,
}

impl TextUi {
    /// Create a new text UI with decomposed handles and a command stack.
    pub(crate) fn new(
        config: &'static station::Config,
        hadr: crate::store::hadr::Handle,
        monitor_tx: broadcast::Sender<MonitorFrame>,
        forward: Option<ForwardHandle>,
        stack: super::command::CommandStack,
    ) -> Self {
        let macros = std::sync::Arc::new(std::sync::Mutex::new(
            crate::apps::command::macros::Macros::default(),
        ));
        let mut stack = stack;
        stack.push_front(Box::new(super::macro_parser::MacroParser::new(macros.clone())));
        Self {
            config,
            hadr,
            monitor_tx,
            forward,
            monitor_file_cancel: std::sync::Arc::new(std::sync::Mutex::new(None)),
            stack,
            macros,
            ui_state: UiState::Normal,
        }
    }

    /// Parse and dispatch a single command line.
    ///
    /// Returns a vec of responses for the mode to send to IO.
    /// Session-local commands (LISTEN, PACLEN, IDLETIME) modify
    /// `session` state directly.
    pub async fn process_line(&mut self, line: &str, session: &mut State) -> Vec<Response> {
        match &self.ui_state {
            UiState::Normal => self.dispatch_normal(line, session).await,
            UiState::AwaitingSysopPassword(_) => {
                // Take the indices out of the state.
                let UiState::AwaitingSysopPassword(indices) =
                    std::mem::replace(&mut self.ui_state, UiState::Normal)
                else {
                    unreachable!()
                };
                self.verify_sysop(line, session, &indices)
            }
            UiState::Defining(_) => {
                let UiState::Defining(mut definition) =
                    std::mem::replace(&mut self.ui_state, UiState::Normal)
                else {
                    unreachable!()
                };
                match definition.line(line, &self.stack) {
                    Ok(crate::apps::command::macros::Step::More) => {
                        self.ui_state = UiState::Defining(definition);
                        vec![]
                    }
                    Ok(crate::apps::command::macros::Step::Done(defined)) => {
                        let name = defined.verb.name.clone();
                        match self.macros.lock().unwrap_or_else(|e| e.into_inner()).define(defined)
                        {
                            Ok(()) => {
                                vec![
                                    Response::Output(format!("{name} defined\n")),
                                    Response::Prompt,
                                ]
                            }
                            Err(e) => {
                                vec![Response::Output(format!("*** {e}\n")), Response::Prompt]
                            }
                        }
                    }
                    Err(e) => {
                        self.ui_state = UiState::Defining(definition);
                        vec![Response::Output(format!("{e}\n"))]
                    }
                }
            }
        }
    }

    /// Dispatch a line in normal mode.
    async fn dispatch_normal(&mut self, line: &str, session: &mut State) -> Vec<Response> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return vec![Response::Prompt];
        }

        let (word, rest) = trimmed.split_once(char::is_whitespace).unwrap_or((trimmed, ""));
        if word.eq_ignore_ascii_case("def") {
            return match crate::apps::command::macros::Definition::start(rest) {
                Ok(definition) => {
                    let name = definition.name().to_owned();
                    self.ui_state = UiState::Defining(Box::new(definition));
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

        let tokens = lex::lex(trimmed);
        if tokens.is_empty() {
            return vec![
                Response::Output(format!("Unknown command: {trimmed}\n")),
                Response::Prompt,
            ];
        }

        // PASSWORD is handled directly — it modifies TextUi state
        // (multi-step challenge/response flow).
        if tokens[0] == Token::Password {
            return self.handle_password();
        }

        // HELP is handled directly — it needs the full stack to
        // collect help entries from all active parsers.
        if matches!(tokens[0], Token::Help | Token::Question) {
            return self.format_help();
        }

        // Dispatch through the composable command stack.
        self.stack.dispatch(&tokens, trimmed, session).await
    }

    /// Format dynamic categorized help from all parsers in the stack.
    fn format_help(&self) -> Vec<Response> {
        let text = super::command::format_help(&self.stack.help_entries());
        vec![Response::Output(text), Response::Prompt]
    }

    /// Handle the PASSWORD command (sysop challenge flow).
    fn handle_password(&mut self) -> Vec<Response> {
        match crate::apps::commands::sysop_challenge(&self.config.station.sysop_password) {
            Ok(indices) => {
                let positions: Vec<String> = indices.iter().map(|i| i.to_string()).collect();
                let challenge = format!("{}\n", positions.join(" "));
                self.ui_state = UiState::AwaitingSysopPassword(indices);
                vec![Response::Output(challenge)]
            }
            Err(e) => vec![Response::Output(format!("{e}\n")), Response::Prompt],
        }
    }

    // ── Sysop password ──────────────────────────────────────────

    /// Verify a sysop password response.
    ///
    /// On success, creates the [`SysopParser`](super::sysop_parser::SysopParser)
    /// and pushes it to the front of the command stack — this is the
    /// structural guarantee that sysop commands are only available
    /// after authentication.
    fn verify_sysop(
        &mut self,
        line: &str,
        session: &mut State,
        indices: &[usize],
    ) -> Vec<Response> {
        let response = line.trim();
        let verified = crate::apps::commands::verify_challenge_response(
            &self.config.station.sysop_password,
            indices,
            response,
        );
        if verified {
            session.set_sysop(true);
            let sysop = super::sysop_parser::SysopParser::new(
                self.config,
                self.hadr.clone(),
                self.monitor_tx.clone(),
                self.forward.clone(),
                self.monitor_file_cancel.clone(),
            );
            self.stack.push_front(Box::new(sysop));
            vec![Response::Output("Ok\n".into()), Response::Prompt]
        } else {
            vec![Response::Prompt]
        }
    }
}

// ── Tests ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    use crate::core::transport::Endpoint;
    use crate::types::{rose, station};

    fn make_ui() -> TextUi {
        let (shared, _cancel) = crate::apps::test_helpers::spawn_station();
        let mheard = crate::apps::test_helpers::make_mheard();
        let sessions_view = shared.sessions.view();
        let (monitor_tx, _) = tokio::sync::broadcast::channel(16);

        let base = super::super::base_parser::BaseParser::new(
            shared.my_id.clone(),
            shared.my_alias.clone(),
            shared.config,
            shared.monitor_log.clone(),
            jiff::Timestamp::now(),
            sessions_view.clone(),
            mheard.clone(),
        );

        // Build full command stack with subsystem parsers.
        use super::super::command::CommandStack;
        let parsers: Vec<Box<dyn super::super::command::CommandParser>> = vec![
            Box::new(super::super::port_parser::PortParser::new(
                shared.connector.clone(),
                mheard.clone(),
            )),
            Box::new(super::super::service_parsers::WpParser::new(
                shared.my_id.clone(),
                shared.wp.clone(),
            )),
            Box::new(super::super::service_parsers::CmsParser),
            Box::new(base),
        ];
        let stack = CommandStack::new(parsers);

        TextUi::new(shared.config, shared.hadr.clone(), monitor_tx, None, stack)
    }

    fn test_state() -> State {
        State::new(
            station::Id::parse("N7LEM").unwrap(),
            false,
            station::Id::parse("N7LEM").unwrap(),
        )
    }

    #[tokio::test]
    async fn empty_input_gives_prompt() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("", &mut state).await;
        assert_eq!(responses, vec![Response::Prompt]);
    }

    #[tokio::test]
    async fn whitespace_input_gives_prompt() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("   ", &mut state).await;
        assert_eq!(responses, vec![Response::Prompt]);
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
        assert_eq!(responses.len(), 2);
        let text = match &responses[0] {
            Response::Output(s) => s.clone(),
            other => panic!("expected Output, got {other:?}"),
        };
        // Categorized help should have category headers.
        assert!(text.contains("Session:\n"), "should have Session category");
        assert!(text.contains("Info:\n"), "should have Info category");
        assert!(text.contains("Ports:\n"), "should have Ports category");
        // Commands should appear under their categories.
        assert!(text.contains("BYE"), "should list BYE");
        assert!(text.contains("HELP"), "should list HELP");
        assert!(text.contains("PORTS"), "should list PORTS");
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn version_returns_output_and_prompt() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("VERSION", &mut state).await;
        assert_eq!(responses, vec![Response::Output("ubpq 1.0\n".into()), Response::Prompt,]);
    }

    #[tokio::test]
    async fn unknown_command_shows_error() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("XYZZY", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown command")));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn chat_unknown_when_not_configured() {
        // When chat is not configured, the ChatParser is not in the
        // stack, so CHAT is an unknown command.
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("CHAT", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown")));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn bbs_unknown_when_not_configured() {
        // When mail/BBS is not configured, the MailParser is not in
        // the stack, so BBS is an unknown command.
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("BBS", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown")));
        assert_eq!(responses[1], Response::Prompt);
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

    #[tokio::test]
    async fn sysop_challenge_flow() {
        let mut ui = make_ui();
        let mut state = test_state();

        // First: PASSWORD command triggers challenge.
        let responses = ui.process_line("PASSWORD", &mut state).await;
        // Should return challenge output (no prompt — waiting for response).
        assert_eq!(responses.len(), 1);
        assert!(matches!(&responses[0], Response::Output(s) if !s.is_empty()));

        // Second: send wrong password.
        let responses = ui.process_line("WRONG", &mut state).await;
        // Should fail silently (just prompt).
        assert_eq!(responses, vec![Response::Prompt]);
        assert!(!state.sysop);
    }

    #[tokio::test]
    async fn ports_returns_output() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("PORTS", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(_)));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn paclen_show() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("PACLEN", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Paclen")));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn paclen_set() {
        let mut ui = make_ui();
        let mut state = test_state();
        let responses = ui.process_line("PACLEN 128", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(_)));
        assert_eq!(responses[1], Response::Prompt);
        assert_eq!(state.paclen, 128);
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
        let usage = vec![
            Response::Output(
                "Usage: CONNECT <callsign>\n\
                 Usage: CONNECT <port> <callsign> [VIA <digi>,...]\n\
                 Usage: CONNECT <x121> [<callsign>]\n"
                    .into(),
            ),
            Response::Prompt,
        ];
        assert_eq!(ui.process_line("C 2043651001 VIA N1CALL", &mut state).await, usage);
        assert_eq!(ui.process_line("C 0000000001 N0CALL N1CALL", &mut state).await, usage);
    }

    #[tokio::test]
    async fn connect_digits_that_are_neither_port_nor_address() {
        let mut ui = make_ui();
        let mut state = test_state();
        assert_eq!(
            ui.process_line("C 70000 N0CALL", &mut state).await,
            vec![
                Response::Output(
                    "CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)\n"
                        .into()
                ),
                Response::Prompt,
            ]
        );
        assert_eq!(
            ui.process_line("C 20436510011", &mut state).await,
            vec![
                Response::Output(
                    "CONNECT: 20436510011 is not a port (1-65535) or an X.121 address (10 digits)\n"
                        .into()
                ),
                Response::Prompt,
            ]
        );
    }

    #[tokio::test]
    async fn connect_usage_lists_the_three_forms() {
        let mut ui = make_ui();
        let mut state = test_state();
        assert_eq!(
            ui.process_line("C", &mut state).await,
            vec![
                Response::Output(
                    "Usage: CONNECT <callsign>\n\
                     Usage: CONNECT <port> <callsign> [VIA <digi>,...]\n\
                     Usage: CONNECT <x121> [<callsign>]\n"
                        .into(),
                ),
                Response::Prompt,
            ]
        );
    }

    // ── Argument parser unit tests ───────────────────────────────

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    // ── NET/ROM connect ──────────────────────────────────────

    #[test]
    fn connect_netrom_basic() {
        let tokens = lex::lex("C N0CALL");
        let target = parse_connect(&mut &tokens[1..]).unwrap();
        assert_eq!(target, ConnectTarget::Netrom { dst: id("N0CALL") });
    }

    /// Digipeaters route AX.25 frames, so a circuit connect cannot
    /// take them: naming them without a port is a usage error, not
    /// a path that is parsed and then dropped.
    #[test]
    fn connect_netrom_rejects_digipeaters() {
        let tokens = lex::lex("C N0CALL VIA N1CALL,N2CALL");
        let ErrMode::Cut(e) = parse_connect(&mut &tokens[1..]).unwrap_err() else {
            panic!("expected a Cut");
        };
        assert_eq!(
            e.to_string(),
            "CONNECT: digipeaters need a port: CONNECT <port> <callsign> VIA <digi>,..."
        );
    }

    #[test]
    fn connect_nc_alias() {
        let tokens = lex::lex("NC N0CALL");
        let target = parse_connect(&mut &tokens[1..]).unwrap();
        assert_eq!(target, ConnectTarget::Netrom { dst: id("N0CALL") });
    }

    #[test]
    fn connect_missing_callsign() {
        let tokens = lex::lex("C");
        let ErrMode::Cut(e) = parse_connect(&mut &tokens[1..]).unwrap_err() else {
            panic!("expected a Cut");
        };
        assert_eq!(
            e.to_string(),
            "Usage: CONNECT <callsign>\n\
             Usage: CONNECT <port> <callsign> [VIA <digi>,...]\n\
             Usage: CONNECT <x121> [<callsign>]"
        );
    }

    // ── L2 connect ───────────────────────────────────────────

    #[test]
    fn connect_l2_basic() {
        let tokens = lex::lex("C 1 N0CALL");
        let target = parse_connect(&mut &tokens[1..]).unwrap();
        assert_eq!(
            target,
            ConnectTarget::Ax25 {
                port: port::Num::try_from(1u32).unwrap(),
                dst: id("N0CALL"),
                via: vec![],
            }
        );
    }

    #[test]
    fn connect_l2_with_via() {
        let tokens = lex::lex("C 3 N0CALL VIA N1CALL,N2CALL");
        let target = parse_connect(&mut &tokens[1..]).unwrap();
        assert_eq!(
            target,
            ConnectTarget::Ax25 {
                port: port::Num::try_from(3u32).unwrap(),
                dst: id("N0CALL"),
                via: vec![id("N1CALL"), id("N2CALL")],
            }
        );
    }

    #[test]
    fn connect_l2_port_with_leading_zeros() {
        let tokens = lex::lex("C 0001 N0CALL");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Ax25 {
                port: port::Num::try_from(1u32).unwrap(),
                dst: id("N0CALL"),
                via: vec![],
            }
        );
    }

    #[test]
    fn connect_l2_max_port() {
        let tokens = lex::lex("C 128 N0CALL");
        let target = parse_connect(&mut &tokens[1..]).unwrap();
        assert_eq!(
            target,
            ConnectTarget::Ax25 {
                port: port::Num::try_from(128u32).unwrap(),
                dst: id("N0CALL"),
                via: vec![],
            }
        );
    }

    #[test]
    fn parse_connect_digits_that_are_neither_port_nor_address() {
        for (line, message) in [
            (
                "C 204365100",
                "CONNECT: 204365100 is not a port (1-65535) or an X.121 address (10 digits)",
            ),
            ("C 0 N0CALL", "CONNECT: 0 is not a port (1-65535) or an X.121 address (10 digits)"),
            (
                "C 70000 N0CALL",
                "CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)",
            ),
        ] {
            let tokens = lex::lex(line);
            let ErrMode::Cut(e) = parse_connect(&mut &tokens[1..]).unwrap_err() else {
                panic!("expected a Cut for {line}");
            };
            assert_eq!(e.to_string(), message);
        }
    }

    #[test]
    fn parse_connect_a_run_longer_than_an_address_is_neither() {
        for line in ["C 00000000001", "C 00000000001 N0CALL", "C 00000000000128 N0CALL"] {
            let tokens = lex::lex(line);
            let ErrMode::Cut(e) = parse_connect(&mut &tokens[1..]).unwrap_err() else {
                panic!("expected a Cut for {line}");
            };
            let Token::Digits(d) = &tokens[1] else {
                panic!("expected digits in {line}");
            };
            assert_eq!(
                e.to_string(),
                format!("CONNECT: {d} is not a port (1-65535) or an X.121 address (10 digits)")
            );
        }
    }

    // ── ROSE connect ─────────────────────────────────────────

    #[test]
    fn connect_rose_basic() {
        let tokens = lex::lex("C 2043651001");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Rose { dst: rose::Address::parse("2043651001").unwrap(), called: None }
        );
    }

    #[test]
    fn connect_rose_keeps_leading_zeros() {
        let tokens = lex::lex("C 0000000001");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Rose { dst: rose::Address::parse("0000000001").unwrap(), called: None }
        );
        let tokens = lex::lex("C 0000000128");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Rose { dst: rose::Address::parse("0000000128").unwrap(), called: None }
        );
    }

    #[test]
    fn connect_rose_above_u32() {
        let tokens = lex::lex("C 9999999999");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Rose { dst: rose::Address::parse("9999999999").unwrap(), called: None }
        );
    }

    #[test]
    fn parse_connect_dials_a_callsign_that_begins_with_a_digit_as_one_station() {
        let id = |s: &str| station::Id::parse(s).unwrap();
        let tokens = lex::lex("C 4X1ABC");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Netrom { dst: id("4X1ABC") }
        );
        let tokens = lex::lex("C 2E0ABC-3");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Netrom { dst: id("2E0ABC-3") }
        );
        let tokens = lex::lex("C 2 4X1ABC VIA 9A1AA,2E0ABC");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Ax25 {
                port: port::Num::try_from(2u32).unwrap(),
                dst: id("4X1ABC"),
                via: vec![id("9A1AA"), id("2E0ABC")]
            }
        );
        let tokens = lex::lex("C 2043651001");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Rose { dst: rose::Address::parse("2043651001").unwrap(), called: None }
        );
    }

    #[test]
    fn parse_connect_rose_takes_a_callsign_after_the_number_and_nothing_else() {
        let tokens = lex::lex("C 2043651001 N0CALL");
        assert_eq!(
            parse_connect(&mut &tokens[1..]).unwrap(),
            ConnectTarget::Rose {
                dst: rose::Address::parse("2043651001").unwrap(),
                called: Some(station::Id::parse("N0CALL").unwrap()),
            }
        );
        for line in [
            "C 2043651001 VIA N1CALL",
            "C 2043651001 N0CALL N1CALL",
            "C 0000000001 N0CALL VIA N1CALL",
        ] {
            let tokens = lex::lex(line);
            let ErrMode::Cut(e) = parse_connect(&mut &tokens[1..]).unwrap_err() else {
                panic!("expected a Cut for {line}");
            };
            assert_eq!(
                e.to_string(),
                "Usage: CONNECT <callsign>\n\
                 Usage: CONNECT <port> <callsign> [VIA <digi>,...]\n\
                 Usage: CONNECT <x121> [<callsign>]"
            );
        }
    }

    #[test]
    fn listen_show() {
        let tokens = lex::lex("LISTEN");
        assert_eq!(parse_listen(&mut &tokens[1..]).unwrap(), command::ListenArgs::Show);
    }

    #[test]
    fn listen_off() {
        let tokens = lex::lex("LISTEN OFF");
        assert_eq!(parse_listen(&mut &tokens[1..]).unwrap(), command::ListenArgs::Off);
    }

    #[test]
    fn listen_zero_is_off() {
        let tokens = lex::lex("LISTEN 0");
        assert_eq!(parse_listen(&mut &tokens[1..]).unwrap(), command::ListenArgs::Off);
    }

    #[test]
    fn listen_zero_with_leading_zeros_is_off() {
        let tokens = lex::lex("LISTEN 00");
        assert_eq!(parse_listen(&mut &tokens[1..]).unwrap(), command::ListenArgs::Off);
        let tokens = lex::lex("LISTEN 000000000000");
        assert_eq!(parse_listen(&mut &tokens[1..]).unwrap(), command::ListenArgs::Off);
    }

    #[test]
    fn listen_rejects_a_port_above_u32() {
        let tokens = lex::lex("LISTEN 99999999999");
        let ErrMode::Cut(e) = parse_listen(&mut &tokens[1..]).unwrap_err() else {
            panic!("expected a Cut");
        };
        assert_eq!(e.to_string(), "invalid port number: 99999999999");
    }

    #[test]
    fn listen_ports() {
        let tokens = lex::lex("LISTEN 1,3");
        let p1 = port::Num::new(1).unwrap();
        let p3 = port::Num::new(3).unwrap();
        assert_eq!(
            parse_listen(&mut &tokens[1..]).unwrap(),
            command::ListenArgs::Ports(vec![p1, p3]),
        );
    }

    #[test]
    fn paclen_parse_show() {
        let tokens = lex::lex("PACLEN");
        assert_eq!(parse_paclen(&mut &tokens[1..]).unwrap(), command::PaclenArgs::Show);
    }

    #[test]
    fn paclen_parse_set() {
        let tokens = lex::lex("PACLEN 236");
        assert_eq!(parse_paclen(&mut &tokens[1..]).unwrap(), command::PaclenArgs::Set(236));
    }

    #[test]
    fn paclen_rejects_a_value_above_u32() {
        let tokens = lex::lex("PACLEN 99999999999");
        let ErrMode::Cut(e) = parse_paclen(&mut &tokens[1..]).unwrap_err() else {
            panic!("expected a Cut");
        };
        assert_eq!(e.to_string(), "value too large: 99999999999");
        let tokens = lex::lex("PACLEN 70000");
        let ErrMode::Cut(e) = parse_paclen(&mut &tokens[1..]).unwrap_err() else {
            panic!("expected a Cut");
        };
        assert_eq!(e.to_string(), "value too large: 70000");
    }

    #[test]
    fn idletime_parse_show() {
        let tokens = lex::lex("IDLETIME");
        assert_eq!(parse_idletime(&mut &tokens[1..]).unwrap(), command::IdleTimeArgs::Show);
    }

    #[test]
    fn idletime_parse_set() {
        let tokens = lex::lex("IDLETIME 300");
        assert_eq!(parse_idletime(&mut &tokens[1..]).unwrap(), command::IdleTimeArgs::Set(300));
    }

    #[test]
    fn digits_parses_token() {
        let tokens = [Token::Digits("0042".into())];
        assert_eq!(digits(&mut &tokens[..]).unwrap(), "0042");
        let not_digits = [Token::Via];
        assert!(matches!(digits(&mut &not_digits[..]), Err(ErrMode::Backtrack(_))));
    }

    #[test]
    fn port_num_validates_range() {
        let tokens = [Token::Digits("1".into())];
        assert_eq!(port_num(&mut &tokens[..]).unwrap(), port::Num::new(1).unwrap());
        let tokens = [Token::Digits("01".into())];
        assert_eq!(port_num(&mut &tokens[..]).unwrap(), port::Num::new(1).unwrap());

        for (text, message) in [
            ("0", "invalid port number: 0"),
            ("65536", "invalid port number: 65536"),
            ("99999999999", "invalid port number: 99999999999"),
        ] {
            let bad = [Token::Digits(text.into())];
            let ErrMode::Cut(e) = port_num(&mut &bad[..]).unwrap_err() else {
                panic!("expected a Cut for {text}");
            };
            assert_eq!(e.to_string(), message);
        }
    }

    #[test]
    fn ident_uppercases() {
        let tokens = lex::lex("n0call");
        assert_eq!(ident(&mut &tokens[..]).unwrap(), "N0CALL");
    }

    #[test]
    fn ident_converts_keyword() {
        let tokens = [Token::Via];
        assert_eq!(ident(&mut &tokens[..]).unwrap(), "VIA");
    }

    #[test]
    fn freeform_text_extracts_after_command() {
        assert_eq!(freeform_text("WP N0CALL"), "N0CALL");
        assert_eq!(freeform_text("RADIO FA014250000"), "FA014250000");
        assert_eq!(freeform_text("WP"), "");
    }

    // ── Macros ──────────────────────────────────────────────────

    const REPL: &str = r#"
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

    fn repl_ui() -> TextUi {
        use crate::apps::command::definitions::Definitions;
        use crate::apps::command::eval::{Control, Evaluated, Operation};
        use crate::apps::node::definitions_parser::DefinitionsParser;
        let mut ui = make_ui();
        ui.stack.push_front(Box::new(
            DefinitionsParser::new(Definitions::parse(REPL).unwrap())
                .on("BYE", Operation::sync(|_, _| Ok(Evaluated::then(Control::Exit))))
                .on(
                    "SHOW",
                    Operation::sync(|bound, _| Ok(Evaluated::value(bound.params[0].clone()))),
                )
                .on(
                    "FLAG",
                    Operation::sync(|bound, _| Ok(Evaluated::value(bound.params[0].clone()))),
                )
                .on(
                    "PICK",
                    Operation::sync(|bound, _| {
                        use crate::apps::command::definitions::Value;
                        Ok(Evaluated::value(Value::Command(
                            bound.params[0].to_string().to_ascii_uppercase(),
                        )))
                    }),
                ),
        ));
        ui
    }

    async fn define(ui: &mut TextUi, state: &mut State, signature: &str, body: &[&str]) {
        let name = signature.split_whitespace().next().unwrap();
        assert_eq!(
            ui.process_line(&format!("def {signature}"), state).await,
            vec![Response::Output(format!(
                "Defining {}; end ends it\n",
                name.replace('*', "").to_ascii_uppercase()
            ))]
        );
        for line in body {
            assert_eq!(ui.process_line(line, state).await, vec![], "{line}");
        }
        assert_eq!(
            ui.process_line("end", state).await,
            vec![
                Response::Output(format!(
                    "{} defined\n",
                    name.replace('*', "").to_ascii_uppercase()
                )),
                Response::Prompt
            ]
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
            vec![Response::Output("1\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("sw /n=5", &mut state).await,
            vec![Response::Output("5\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("end", &mut state).await,
            vec![Response::Output("*** end outside a definition\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("DEF if", &mut state).await,
            vec![Response::Output("*** if is a special form\n".into()), Response::Prompt]
        );
        ui.process_line("def sw*ing", &mut state).await;
        assert_eq!(
            ui.process_line("end", &mut state).await,
            vec![
                Response::Output("*** commands SWEEP and SWING both answer to SW\n".into()),
                Response::Prompt
            ]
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
            vec![Response::Output("TEST defined\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("test", &mut state).await,
            vec![Response::Output("2\n".into()), Response::Prompt]
        );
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
            vec![Response::Output("*** Usage: T[EST]\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_flag_is_a_bool_in_the_scope() {
        let mut ui = repl_ui();
        let mut state = test_state();
        define(&mut ui, &mut state, "fl*ip /m*ine:bool", &["flag [mine]"]).await;
        assert_eq!(
            ui.process_line("flip /mine", &mut state).await,
            vec![Response::Output("yes\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("flip", &mut state).await,
            vec![Response::Output("no\n".into()), Response::Prompt]
        );
        assert_eq!(
            ui.process_line("flip /nomine", &mut state).await,
            vec![Response::Output("no\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_macro_in_argument_position_is_worth_its_last_line() {
        let mut ui = repl_ui();
        let mut state = test_state();
        define(&mut ui, &mut state, "th*ree", &["show 1", "show 3"]).await;
        assert_eq!(
            ui.process_line("show [three]", &mut state).await,
            vec![Response::Output("3\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_computed_form_in_a_body_is_bound_in_the_macro_scope() {
        let mut ui = repl_ui();
        let mut state = test_state();
        define(&mut ui, &mut state, "ch*oose n:int", &["[pick show] [n]"]).await;
        assert_eq!(
            ui.process_line("choose 4", &mut state).await,
            vec![Response::Output("4\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_macro_that_never_ends_is_stopped() {
        let mut ui = repl_ui();
        let mut state = test_state();
        define(&mut ui, &mut state, "lo*op", &["loop"]).await;
        assert_eq!(
            ui.process_line("loop", &mut state).await,
            vec![Response::Output("*** LOOP stopped after 64 lines\n".into()), Response::Prompt]
        );
    }
}
