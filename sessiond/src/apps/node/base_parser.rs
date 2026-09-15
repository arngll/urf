// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Base command parser — universal commands available to every session.
//!
//! Design: [composable-commands](/docs/design/composable-commands.md)
//!
//! Handles commands that are always present regardless of node
//! configuration or authentication state: session management (BYE,
//! QUIT, LISTEN, PACLEN, IDLETIME), information queries (HELP, VERSION,
//! INFO, CAL, USERS, STATS, DUMP, FINDBUFFS, TELSTATUS, LINKED), and
//! connection initiation (CONNECT, NC).

use async_trait::async_trait;
use winnow::prelude::*;

use crate::apps::command;
use crate::apps::commands;
use crate::core::sessions::SessionsView;
use crate::types::station;
use jiff::Timestamp;

use super::command::{CommandParser, HelpEntry};
use super::lex::Token;
use super::text_ui::{
    ConnectTarget, ParseError, Response, parse_connect, parse_idletime, parse_listen, parse_paclen,
};
use crate::apps::format::ResponseFormat;
use crate::apps::session::State;
use crate::apps::session::mode::Next;
use crate::core::transport::Endpoint;

/// Base command parser — always present at the bottom of the stack.
///
/// Holds the minimum set of handles needed for universal commands.
/// Subsystem-specific handles (mail, chat, APRS, etc.) belong in
/// their respective parsers.
pub(crate) struct BaseParser {
    my_id: station::Id,
    my_alias: String,
    config: &'static station::Config,
    monitor_log: crate::core::monitor::MonitorLog,
    started_at: Timestamp,
    sessions: SessionsView,
    mheard: crate::store::mheard::Handle,
}

impl BaseParser {
    /// Create a new base parser with the required handles.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        my_id: station::Id,
        my_alias: String,
        config: &'static station::Config,
        monitor_log: crate::core::monitor::MonitorLog,
        started_at: Timestamp,
        sessions: SessionsView,
        mheard: crate::store::mheard::Handle,
    ) -> Self {
        Self { my_id, my_alias, config, monitor_log, started_at, sessions, mheard }
    }

    fn calling_as(&self) -> station::Id {
        self.config.station.ax25_callsign.clone().unwrap_or_else(|| self.my_id.clone())
    }

    /// Compute uptime from wall-clock time.
    fn uptime(&self) -> jiff::SignedDuration {
        let secs = Timestamp::now().as_second() - self.started_at.as_second();
        jiff::SignedDuration::from_secs(secs.max(0))
    }

    /// Convert a parse result to a response vec, handling errors.
    fn parse_result<T>(result: ModalResult<T, ParseError>) -> Result<T, Vec<Response>> {
        result.map_err(|e| {
            let msg = match e {
                winnow::error::ErrMode::Backtrack(err) | winnow::error::ErrMode::Cut(err) => {
                    format!("{err}\n")
                }
                winnow::error::ErrMode::Incomplete(_) => "incomplete input\n".into(),
            };
            vec![Response::Output(msg), Response::Prompt]
        })
    }
}

#[async_trait]
impl CommandParser for BaseParser {
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        _line: &str,
        state: &mut State,
    ) -> Option<Vec<Response>> {
        let input = &mut &tokens[1..];

        match &tokens[0] {
            // ── Session lifecycle ────────────────────────────────
            Token::Bye | Token::Quit => Some(vec![Response::Disconnect]),

            // ── Session-local settings ──────────────────────────
            Token::Listen => {
                let args = match Self::parse_result(parse_listen(input)) {
                    Ok(a) => a,
                    Err(r) => return Some(r),
                };
                Some(vec![Response::Output(handle_listen(state, args)), Response::Prompt])
            }
            Token::Paclen => {
                let args = match Self::parse_result(parse_paclen(input)) {
                    Ok(a) => a,
                    Err(r) => return Some(r),
                };
                Some(vec![Response::Output(handle_paclen(state, args)), Response::Prompt])
            }
            Token::IdleTime => {
                let args = match Self::parse_result(parse_idletime(input)) {
                    Ok(a) => a,
                    Err(r) => return Some(r),
                };
                Some(vec![Response::Output(handle_idletime(state, args)), Response::Prompt])
            }

            // ── Information queries ─────────────────────────────
            // HELP/? is intercepted by TextUi before the stack
            // (it needs the full stack to collect categorized entries).
            Token::Version => Some(vec![Response::Output("ubpq 1.0\n".into()), Response::Prompt]),
            Token::Cal => {
                let d = jiff::Timestamp::now()
                    .to_zoned(jiff::tz::TimeZone::UTC)
                    .strftime("%Y-%m-%d %H:%M:%S UTC");
                Some(vec![Response::Output(format!("{d}\n")), Response::Prompt])
            }
            Token::Users => {
                let data = crate::apps::commands::query_users(&self.my_id, &self.sessions);
                Some(vec![Response::Output(data.format()), Response::Prompt])
            }
            Token::Info => {
                let data = commands::cmd_info(
                    &self.my_id,
                    &self.my_alias,
                    &self.config.station.info,
                    &self.sessions,
                );
                Some(vec![Response::Output(data.format()), Response::Prompt])
            }
            Token::Stats => {
                let data = commands::cmd_stats(self.uptime(), &self.sessions);
                Some(vec![Response::Output(data.format()), Response::Prompt])
            }
            Token::Dump => {
                let data = commands::cmd_dump(
                    &self.my_id,
                    &self.my_alias,
                    &self.monitor_log,
                    &self.sessions,
                    &self.mheard,
                );
                Some(vec![Response::Output(data.format()), Response::Prompt])
            }
            Token::TelStatus => {
                let n = commands::cmd_telstatus(&self.sessions);
                Some(vec![Response::Output(format!("Telnet sessions: {n}\n")), Response::Prompt])
            }
            Token::Linked => {
                let data = commands::cmd_linked(&self.sessions);
                Some(vec![Response::Output(data.format()), Response::Prompt])
            }

            // ── Connection initiation ───────────────────────────
            Token::Connect | Token::Nc => {
                let target = match Self::parse_result(parse_connect(input)) {
                    Ok(v) => v,
                    Err(r) => return Some(r),
                };
                // A circuit names the operator who placed it; a
                // link's frames name the node as their source.
                let endpoint = match target {
                    ConnectTarget::Netrom { dst } => {
                        Endpoint::Netrom { dst, user: state.id.clone() }
                    }
                    ConnectTarget::Ax25 { port, dst, via } => {
                        Endpoint::Ax25 { port, dst, via, src: self.calling_as() }
                    }
                    ConnectTarget::Rose { dst, called } => {
                        Endpoint::Rose { dst, user: state.id.clone(), called }
                    }
                };
                let msg = format!("Connecting to {endpoint}...\n");
                Some(vec![Response::Output(msg), Response::Transition(Next::Call(endpoint))])
            }

            // ── Not ours ────────────────────────────────────────
            _ => None,
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![
            HelpEntry::new("BYE", "Disconnect from node", "Session"),
            HelpEntry::new("CAL", "Current date/time", "Info"),
            HelpEntry::new("CONNECT", "Connect to a station or X.121 address", "Session"),
            HelpEntry::new("DUMP", "Diagnostic dump", "Info"),
            HelpEntry::new("FINDBUFFS", "Buffer statistics", "Info"),
            HelpEntry::new("HELP", "Display available commands", "Info"),
            HelpEntry::new("IDLETIME", "Set idle timeout", "Session"),
            HelpEntry::new("INFO", "Node information", "Info"),
            HelpEntry::new("LINKED", "Gateway sessions", "Info"),
            HelpEntry::new("LISTEN", "Set listen ports", "Session"),
            HelpEntry::new("NC", "Connect to a station or X.121 address", "Session"),
            HelpEntry::new("PACLEN", "Set packet length", "Session"),
            HelpEntry::new("QUIT", "Disconnect from node", "Session"),
            HelpEntry::new("STATS", "Port statistics", "Info"),
            HelpEntry::new("TELSTATUS", "Telnet session count", "Info"),
            HelpEntry::new("USERS", "Active sessions", "Info"),
            HelpEntry::new("VERSION", "Software version", "Info"),
        ]
    }
}

// ── Session-local command handlers ──────────────────────────────────

/// Handle a LISTEN command (session-local state).
fn handle_listen(state: &mut State, args: command::ListenArgs) -> String {
    match args {
        command::ListenArgs::Show => "Usage: LISTEN [OFF | port ...]\n".into(),
        command::ListenArgs::Off => state.apply_listen_mask(0),
        command::ListenArgs::Ports(ports) => {
            let mask = ports.iter().fold(0u16, |acc, p| {
                let bit = u16::from(p.get());
                acc | (1 << (bit - 1))
            });
            state.apply_listen_mask(mask)
        }
    }
}

/// Handle a PACLEN command (session-local state).
fn handle_paclen(state: &mut State, args: command::PaclenArgs) -> String {
    match args {
        command::PaclenArgs::Show => format!("Paclen: {}\n", state.paclen),
        command::PaclenArgs::Set(val) => state.apply_paclen(val),
    }
}

/// Handle an IDLETIME command (session-local state).
fn handle_idletime(state: &mut State, args: command::IdleTimeArgs) -> String {
    match args {
        command::IdleTimeArgs::Show => {
            format!("Idle timeout: {} seconds\n", state.idle_timeout_secs)
        }
        command::IdleTimeArgs::Set(val) => state.apply_idletime(val),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::station;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    fn make_base_parser() -> BaseParser {
        let config = crate::test_util::test_config();
        let config: &'static _ = Box::leak(Box::new(config));
        let (_profiles, _wp, _hadr, mheard, _messages) =
            crate::store::open_stores(config).expect("open test stores");

        let sessions = crate::core::sessions::Sessions::new();
        let monitor_log: crate::core::monitor::MonitorLog =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let my_id = crate::types::station::Id::parse("N7LEM").unwrap();

        BaseParser::new(
            my_id,
            "TEST".to_string(),
            config,
            monitor_log,
            jiff::Timestamp::now(),
            sessions.view(),
            mheard,
        )
    }
    #[tokio::test]
    async fn bye_returns_disconnect() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Bye];
        let result = parser.dispatch(&tokens, "bye", &mut state).await;
        assert_eq!(result, Some(vec![Response::Disconnect]));
    }

    #[tokio::test]
    async fn quit_returns_disconnect() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Quit];
        let result = parser.dispatch(&tokens, "quit", &mut state).await;
        assert_eq!(result, Some(vec![Response::Disconnect]));
    }

    #[tokio::test]
    async fn help_falls_through_to_stack() {
        // HELP is intercepted by TextUi before reaching the stack,
        // so BaseParser returns None for it.
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Help];
        let result = parser.dispatch(&tokens, "help", &mut state).await;
        assert_eq!(result, None);
    }

    #[tokio::test]
    async fn version_returns_version_string() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Version];
        let result = parser.dispatch(&tokens, "version", &mut state).await.unwrap();
        assert_eq!(result[0], Response::Output("ubpq 1.0\n".into()));
    }

    #[tokio::test]
    async fn cal_returns_date() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Cal];
        let result = parser.dispatch(&tokens, "cal", &mut state).await.unwrap();
        assert!(matches!(&result[0], Response::Output(s) if s.contains("UTC")));
    }

    #[tokio::test]
    async fn users_returns_output() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Users];
        let result = parser.dispatch(&tokens, "users", &mut state).await.unwrap();
        assert!(matches!(&result[0], Response::Output(_)));
        assert_eq!(result.last(), Some(&Response::Prompt));
    }

    #[tokio::test]
    async fn connect_returns_transition() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Connect, Token::Ident("VK2DOT".into())];
        let result = parser.dispatch(&tokens, "connect VK2DOT", &mut state).await.unwrap();
        assert!(matches!(&result[0], Response::Output(s) if s.contains("Connecting")));
        assert!(matches!(&result[1], Response::Transition(Next::Call(Endpoint::Netrom { .. }))));
    }

    #[tokio::test]
    async fn connect_l2_returns_transition() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Connect, Token::Digits("1".into()), Token::Ident("VK2DOT".into())];
        let result = parser.dispatch(&tokens, "connect 1 VK2DOT", &mut state).await.unwrap();
        assert!(matches!(&result[0], Response::Output(s) if s.contains("port 1")));
        assert!(matches!(
            &result[1],
            Response::Transition(Next::Call(Endpoint::Ax25 { port, dst, via, .. }))
                if port == &crate::types::port::Num::try_from(1u32).unwrap()
                    && dst == &crate::types::station::Id::parse("VK2DOT").unwrap()
                    && via.is_empty()
        ));
    }

    #[tokio::test]
    async fn connect_l2_names_the_configured_source() {
        let mut config = crate::test_util::test_config();
        config.station.ax25_callsign = Some(crate::types::station::Id::parse("N7LEM-5").unwrap());
        let config: &'static _ = Box::leak(Box::new(config));
        let (_profiles, _wp, _hadr, mheard, _messages) =
            crate::store::open_stores(config).expect("open test stores");
        let sessions = crate::core::sessions::Sessions::new();
        let monitor_log: crate::core::monitor::MonitorLog =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let mut parser = BaseParser::new(
            crate::types::station::Id::parse("N7LEM").unwrap(),
            "TEST".to_string(),
            config,
            monitor_log,
            jiff::Timestamp::now(),
            sessions.view(),
            mheard,
        );
        let mut state = test_state();
        let tokens = vec![Token::Connect, Token::Digits("1".into()), Token::Ident("VK2DOT".into())];
        let result = parser.dispatch(&tokens, "connect 1 VK2DOT", &mut state).await.unwrap();
        assert!(matches!(
            &result[1],
            Response::Transition(Next::Call(Endpoint::Ax25 { src, .. }))
                if src == &crate::types::station::Id::parse("N7LEM-5").unwrap()
        ));
    }

    #[tokio::test]
    async fn connect_l2_names_the_node_when_no_source_is_configured() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Connect, Token::Digits("1".into()), Token::Ident("VK2DOT".into())];
        let result = parser.dispatch(&tokens, "connect 1 VK2DOT", &mut state).await.unwrap();
        assert!(matches!(
            &result[1],
            Response::Transition(Next::Call(Endpoint::Ax25 { src, .. }))
                if src == &crate::types::station::Id::parse("N7LEM").unwrap()
        ));
    }

    #[tokio::test]
    async fn connect_rose_returns_transition() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = crate::apps::node::lex::lex("C 2043651001");
        let result = parser.dispatch(&tokens, "C 2043651001", &mut state).await.unwrap();
        assert_eq!(
            result,
            vec![
                Response::Output("Connecting to 2043651001...\n".into()),
                Response::Transition(Next::Call(Endpoint::Rose {
                    dst: crate::types::rose::Address::parse("2043651001").unwrap(),
                    user: station::Id::parse("N7LEM").unwrap(),
                    called: None,
                })),
            ]
        );
    }

    #[tokio::test]
    async fn connect_missing_callsign() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Connect];
        let result = parser.dispatch(&tokens, "connect", &mut state).await.unwrap();
        assert!(matches!(&result[0], Response::Output(s) if s.contains("Usage")));
    }

    #[tokio::test]
    async fn listen_show() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Listen];
        let result = parser.dispatch(&tokens, "listen", &mut state).await.unwrap();
        assert!(matches!(&result[0], Response::Output(s) if s.contains("Usage")));
    }

    #[tokio::test]
    async fn linked_returns_output() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Linked];
        let result = parser.dispatch(&tokens, "linked", &mut state).await.unwrap();
        assert!(matches!(&result[0], Response::Output(_)));
    }

    #[tokio::test]
    async fn unknown_token_returns_none() {
        let mut parser = make_base_parser();
        let mut state = test_state();
        let tokens = vec![Token::Nodes];
        let result = parser.dispatch(&tokens, "nodes", &mut state).await;
        assert_eq!(result, None);
    }

    #[test]
    fn help_names_the_x121_address() {
        let parser = make_base_parser();
        let connect: Vec<HelpEntry> = parser
            .help_entries()
            .into_iter()
            .filter(|e| e.command == "CONNECT" || e.command == "NC")
            .collect();
        assert_eq!(
            connect,
            vec![
                HelpEntry::new("CONNECT", "Connect to a station or X.121 address", "Session"),
                HelpEntry::new("NC", "Connect to a station or X.121 address", "Session"),
            ]
        );
    }

    #[test]
    fn help_entries_nonempty() {
        let parser = make_base_parser();
        let entries = parser.help_entries();
        assert!(!entries.is_empty());
        assert!(entries.iter().any(|e| e.command == "HELP"));
        assert!(entries.iter().any(|e| e.command == "BYE"));
        assert!(entries.iter().any(|e| e.command == "CONNECT"));
    }
}
