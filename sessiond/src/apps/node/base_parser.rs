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
                let bit = p.get();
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

/// The session's own commands, as definitions.
#[allow(dead_code)]
pub(crate) const DEFINITIONS: &str = include_str!("definitions/base.kdl");

/// The definitions parser for the session's own commands.
#[allow(clippy::too_many_arguments, dead_code)]
pub(crate) fn parser(
    my_id: station::Id,
    my_alias: String,
    config: &'static station::Config,
    monitor_log: crate::core::monitor::MonitorLog,
    started_at: Timestamp,
    sessions: SessionsView,
    mheard: crate::store::mheard::Handle,
) -> super::definitions_parser::DefinitionsParser {
    let _ = (my_id, my_alias, config, monitor_log, started_at, sessions, mheard);
    super::definitions_parser::DefinitionsParser::new(
        crate::apps::command::definitions::Definitions::parse(DEFINITIONS)
            .expect("the session definitions are checked by their test"),
    )
}

#[cfg(test)]
mod defined {
    use super::*;
    use crate::apps::command::definitions::Definitions;
    use crate::apps::node::command::CommandStack;
    use crate::types::port;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    fn stack() -> CommandStack {
        let (ts, _cancel) = crate::apps::test_helpers::spawn_station();
        std::mem::forget(_cancel);
        let mheard = crate::apps::test_helpers::make_mheard();
        CommandStack::new(vec![Box::new(parser(
            ts.my_id.clone(),
            ts.my_alias.clone(),
            ts.config,
            ts.monitor_log.clone(),
            ts.started_at,
            ts.sessions.view(),
            mheard,
        ))])
    }

    async fn say(stack: &mut CommandStack, state: &mut State, line: &str) -> Vec<Response> {
        stack.dispatch(&[], line, state).await
    }

    #[test]
    fn the_definitions_parse_and_name_every_session_command() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "BYE",
                "QUIT",
                "LISTEN",
                "PACLEN",
                "IDLETIME",
                "CONNECT",
                "VERSION",
                "CAL",
                "USERS",
                "INFO",
                "STATS",
                "DUMP",
                "TELSTATUS",
                "LINKED"
            ]
        );
        assert_eq!(defs.abbrev("nc"), Some("connect"));
        assert_eq!(defs.command("c").unwrap().usage(), "C[ONNECT] [target]");
        assert_eq!(defs.command("lis").unwrap().usage(), "LIS[TEN] [port...]");
        assert_eq!(defs.command("pac").unwrap().usage(), "PAC[LEN] [length]");
        assert!(defs.command("l").is_none(), "L is no session command");
        assert_eq!(defs.command("linked").unwrap().name, "LINKED");
        let help = defs.help();
        let connect = help.iter().find(|e| e.command == "C[ONNECT]").unwrap();
        assert_eq!(
            (connect.category.as_ref(), connect.description.as_ref()),
            ("Session", "Connect to a station or X.121 address")
        );
        let nc = help.iter().find(|e| e.command == "NC").unwrap();
        assert_eq!((nc.category.as_ref(), nc.description.as_ref()), ("Abbreviations", "connect"));
    }

    #[tokio::test]
    #[ignore = "usrv-6dh.5.2"]
    async fn bye_and_quit_exit() {
        let mut stack = stack();
        let mut state = test_state();
        assert_eq!(say(&mut stack, &mut state, "bye").await, vec![Response::Disconnect]);
        assert_eq!(say(&mut stack, &mut state, "Q").await, vec![Response::Disconnect]);
    }

    #[tokio::test]
    #[ignore = "usrv-6dh.5.2"]
    async fn the_information_commands_are_worth_their_text() {
        let mut stack = stack();
        let mut state = test_state();
        assert_eq!(
            say(&mut stack, &mut state, "version").await,
            vec![Response::Output("ubpq 1.0\n".into()), Response::Prompt]
        );
        let [Response::Output(cal), Response::Prompt] =
            &say(&mut stack, &mut state, "cal").await[..]
        else {
            panic!("cal")
        };
        assert!(cal.ends_with(" UTC\n"), "{cal}");
        assert_eq!(
            say(&mut stack, &mut state, "tels").await,
            vec![Response::Output("Telnet sessions: 0\n".into()), Response::Prompt]
        );
        for line in ["users", "info", "stats", "dump", "linked"] {
            let responses = say(&mut stack, &mut state, line).await;
            assert!(
                matches!(&responses[..], [Response::Output(text), Response::Prompt] if text.ends_with('\n') && !text.ends_with("\n\n")),
                "{line}: {responses:?}"
            );
        }
        assert_eq!(
            say(&mut stack, &mut state, "version x").await,
            vec![Response::Output("*** Usage: VER[SION]\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    #[ignore = "usrv-6dh.5.2"]
    async fn the_session_settings_are_shown_and_set() {
        let mut stack = stack();
        let mut state = test_state();
        assert_eq!(
            say(&mut stack, &mut state, "paclen").await,
            vec![Response::Output("Paclen: 0\n".into()), Response::Prompt]
        );
        assert_eq!(
            say(&mut stack, &mut state, "pac 128").await,
            vec![Response::Output("Paclen: 128\n".into()), Response::Prompt]
        );
        assert_eq!(state.paclen, 128);
        assert_eq!(
            say(&mut stack, &mut state, "paclen x").await,
            vec![
                Response::Output("*** PACLEN: length takes an integer, not \"x\"\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "paclen 0").await,
            vec![
                Response::Output("*** PACLEN: length takes 1..256, not \"0\"\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "idletime").await,
            vec![Response::Output("Idle timeout: 0 seconds\n".into()), Response::Prompt]
        );
        assert_eq!(
            say(&mut stack, &mut state, "idle 60").await,
            vec![Response::Output("Idle timeout: 60 seconds\n".into()), Response::Prompt]
        );
        assert_eq!(state.idle_timeout_secs, 60);
        assert_eq!(
            say(&mut stack, &mut state, "listen").await,
            vec![Response::Output("Listen mode OFF\n".into()), Response::Prompt]
        );
        assert_eq!(
            say(&mut stack, &mut state, "listen 1,3 5").await,
            vec![
                Response::Output("Listen mode ON for port(s): 1, 3, 5\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(state.listen_mask, 0b10101);
        assert_eq!(
            say(&mut stack, &mut state, "listen").await,
            vec![
                Response::Output("Listen mode ON for port(s): 1, 3, 5\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "listen off").await,
            vec![Response::Output("Listen mode OFF\n".into()), Response::Prompt]
        );
        assert_eq!(state.listen_mask, 0);
        assert_eq!(
            say(&mut stack, &mut state, "listen 17").await,
            vec![
                Response::Output("*** LISTEN: 17 is not a port (1-16) or OFF\n".into()),
                Response::Prompt
            ]
        );
    }

    #[tokio::test]
    #[ignore = "usrv-6dh.5.2"]
    async fn connect_names_where_it_goes_and_leaves_for_it() {
        let mut stack = stack();
        let mut state = test_state();
        let n7lem = station::Id::parse("N7LEM").unwrap();
        let vk2dot = station::Id::parse("VK2DOT").unwrap();
        assert_eq!(
            say(&mut stack, &mut state, "connect VK2DOT").await,
            vec![
                Response::Output("Connecting to VK2DOT...\n".into()),
                Response::Transition(Next::Call(Endpoint::Netrom {
                    dst: vk2dot.clone(),
                    user: n7lem.clone()
                }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "nc 1 vk2dot via n1abc,n2abc").await,
            vec![
                Response::Output("Connecting to VK2DOT on port 1 via N1ABC, N2ABC...\n".into()),
                Response::Transition(Next::Call(Endpoint::Ax25 {
                    port: port::Num::new(1).unwrap(),
                    dst: vk2dot,
                    via: vec![
                        station::Id::parse("N1ABC").unwrap(),
                        station::Id::parse("N2ABC").unwrap()
                    ],
                    src: n7lem.clone(),
                }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "C 2043651001 N0CALL").await,
            vec![
                Response::Output("Connecting to N0CALL at 2043651001...\n".into()),
                Response::Transition(Next::Call(Endpoint::Rose {
                    dst: crate::types::rose::Address::parse("2043651001").unwrap(),
                    user: n7lem,
                    called: Some(station::Id::parse("N0CALL").unwrap()),
                }))
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "c").await,
            vec![
                Response::Output(format!("*** Usage: {}\n", crate::apps::node::connect::USAGE)),
                Response::Prompt
            ]
        );
        assert_eq!(
            say(&mut stack, &mut state, "c 70000 N0CALL").await,
            vec![
                Response::Output(
                    "*** CONNECT: 70000 is not a port (1-65535) or an X.121 address (10 digits)\n"
                        .into()
                ),
                Response::Prompt
            ]
        );
    }
}
