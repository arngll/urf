// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Port and monitoring command parser.
//!
//! Design: [composable-commands](/docs/design/composable-commands.md)
//!
//! Handles port information queries and MHEARD variants: PORTS,
//! MHEARD, MU/ML/MV/MUV/MLV.  Radio operations (CQ, UNPROTO,
//! ATTACH) return with the protocol engine.

use async_trait::async_trait;
use winnow::combinator::opt;
use winnow::prelude::*;

use std::sync::Arc;

use crate::apps::command;
use crate::apps::commands;
use crate::core::transport::Connector;
use crate::types::port;

use super::command::{CommandParser, HelpEntry};
use super::lex::Token;
use super::text_ui::{ParseError, Response, port_num};
use crate::apps::format::ResponseFormat;
use crate::apps::session::State;

/// Resolve the system's local IANA timezone, falling back to UTC.
fn local_tz() -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::system()
}

/// Convert a winnow parse error to response vec.
fn parse_error_responses(err: winnow::error::ErrMode<ParseError>) -> Vec<Response> {
    let msg = match err {
        winnow::error::ErrMode::Backtrack(e) | winnow::error::ErrMode::Cut(e) => e.to_string(),
        winnow::error::ErrMode::Incomplete(_) => unreachable!("not a streaming parser"),
    };
    vec![Response::Output(format!("{msg}\n")), Response::Prompt]
}

/// Try to parse; on error, return `Some(error_responses)` for early exit.
macro_rules! try_parse {
    ($expr:expr) => {
        match $expr {
            Ok(v) => v,
            Err(e) => return Some(parse_error_responses(e)),
        }
    };
}

/// Port and monitoring command parser.
///
/// PORTS renders the protocol engine's port set (empty while no
/// backend is attached); the MHEARD family reads the heard-stations
/// store.
pub(crate) struct PortParser {
    connector: Arc<dyn Connector>,
    mheard: crate::store::mheard::Handle,
}

/// The PORTS listing: one line per port the engine offers, or a word
/// on why there are none.
fn ports_listing(
    ports: &std::collections::BTreeMap<port::Num, crate::core::transport::Port>,
) -> String {
    if ports.is_empty() {
        return "No ports — protocol engine not attached\n".to_string();
    }
    let mut out = String::from("Ports:\n");
    for p in ports.values() {
        let station = p.station.as_ref().map_or_else(|| "-".to_string(), ToString::to_string);
        out.push_str(&format!(
            "{:>3} {:<8} {:<9} {}:{}\n",
            p.num, p.name, station, p.modem, p.channel
        ));
    }
    out
}

impl PortParser {
    /// Create a new port parser.
    pub(crate) fn new(connector: Arc<dyn Connector>, mheard: crate::store::mheard::Handle) -> Self {
        Self { connector, mheard }
    }

    /// Format MHEARD extended entries with display options.
    fn mheard_ext(
        &self,
        tz: jiff::tz::TimeZone,
        verbose: bool,
        port: Option<port::Num>,
    ) -> Vec<Response> {
        let entries = commands::cmd_mheard_ext(&self.mheard, port);
        let display = command::MheardExtDisplay { entries, tz, verbose };
        vec![Response::Output(display.format()), Response::Prompt]
    }
}

#[async_trait]
impl CommandParser for PortParser {
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        _line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        let input = &mut &tokens[1..];
        match &tokens[0] {
            Token::Ports => Some(vec![
                Response::Output(ports_listing(&self.connector.ports())),
                Response::Prompt,
            ]),
            Token::Mheard => {
                let data = commands::cmd_mheard(&self.mheard);
                Some(vec![Response::Output(data.format()), Response::Prompt])
            }
            Token::MheardUid => {
                let port = try_parse!(opt(port_num).parse_next(input));
                Some(self.mheard_ext(jiff::tz::TimeZone::UTC, false, port))
            }
            Token::MheardLocal => {
                let port = try_parse!(opt(port_num).parse_next(input));
                Some(self.mheard_ext(local_tz(), false, port))
            }
            Token::MheardVerbose => {
                let port = try_parse!(opt(port_num).parse_next(input));
                Some(self.mheard_ext(local_tz(), true, port))
            }
            Token::MheardUidVerbose => {
                let port = try_parse!(opt(port_num).parse_next(input));
                Some(self.mheard_ext(jiff::tz::TimeZone::UTC, true, port))
            }
            Token::MheardLocalVerbose => {
                let port = try_parse!(opt(port_num).parse_next(input));
                Some(self.mheard_ext(local_tz(), true, port))
            }
            _ => None,
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![
            HelpEntry::new("MHEARD", "Heard stations list", "Ports"),
            HelpEntry::new("ML", "Heard stations (local time)", "Ports"),
            HelpEntry::new("MU", "Heard stations (UTC)", "Ports"),
            HelpEntry::new("MV", "Heard stations (verbose)", "Ports"),
            HelpEntry::new("PORTS", "Configured ports", "Ports"),
        ]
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

    fn make_port_parser() -> PortParser {
        let (shared, _cancel) = crate::apps::test_helpers::spawn_station();
        let mheard = crate::apps::test_helpers::make_mheard();
        PortParser::new(shared.connector.clone(), mheard)
    }

    #[test]
    fn ports_lists_each_port_with_its_name_callsign_modem_and_channel() {
        let port = |num: u16, name: &str, station: Option<&str>, modem: &str, channel: &str| {
            (
                port::Num::new(num).unwrap(),
                crate::core::transport::Port {
                    num: port::Num::new(num).unwrap(),
                    name: name.into(),
                    station: station.map(|s| station::Id::parse(s).unwrap()),
                    modem: modem.into(),
                    channel: channel.into(),
                },
            )
        };
        let ports = std::collections::BTreeMap::from([
            port(1, "vhf0", Some("KZ2X-3"), "tw", "vhf0"),
            port(2, "vhf1", Some("KZ2X"), "tw", "vhf1"),
            port(3, "udp0", None, "udp", "udp0"),
        ]);
        assert_eq!(
            ports_listing(&ports),
            "Ports:\n  1 vhf0     KZ2X-3    tw:vhf0\n  2 vhf1     KZ2X      tw:vhf1\n  3 udp0     -         udp:udp0\n"
        );
        assert_eq!(
            ports_listing(&std::collections::BTreeMap::new()),
            "No ports — protocol engine not attached\n"
        );
    }

    #[tokio::test]
    async fn ports_dispatches() {
        let mut parser = make_port_parser();
        let mut state = test_state();
        let tokens = super::super::lex::lex("PORTS");
        let result = parser.dispatch(&tokens, "PORTS", &mut state).await;
        assert!(result.is_some());
    }

    #[tokio::test]
    async fn mheard_dispatches() {
        let mut parser = make_port_parser();
        let mut state = test_state();
        let tokens = super::super::lex::lex("MHEARD");
        let result = parser.dispatch(&tokens, "MHEARD", &mut state).await;
        assert!(result.is_some());
    }

    #[tokio::test]
    async fn unknown_returns_none() {
        let mut parser = make_port_parser();
        let mut state = test_state();
        let tokens = vec![Token::Ident("XYZZY".into())];
        assert!(parser.dispatch(&tokens, "XYZZY", &mut state).await.is_none());
    }

    #[test]
    fn help_entries_correct() {
        let parser = make_port_parser();
        let entries = parser.help_entries();
        assert!(entries.iter().all(|e| e.category == "Ports"));
        assert_eq!(entries.len(), 5);
    }
}

/// The port and heard-station commands, as definitions.
#[allow(dead_code)]
pub(crate) const DEFINITIONS: &str = include_str!("definitions/ports.kdl");

/// The definitions parser for PORTS and the MHEARD family.
#[allow(dead_code)]
pub(crate) fn parser(
    connector: Arc<dyn Connector>,
    mheard: crate::store::mheard::Handle,
) -> super::definitions_parser::DefinitionsParser {
    let _ = (connector, mheard);
    super::definitions_parser::DefinitionsParser::new(
        crate::apps::command::definitions::Definitions::parse(DEFINITIONS)
            .expect("the port definitions are checked by their test"),
    )
}

#[cfg(test)]
mod defined {
    use super::*;
    use crate::apps::command::definitions::Definitions;
    use crate::apps::node::command::CommandStack;
    use crate::types::station;

    fn test_state() -> State {
        let id = station::Id::parse("N7LEM").unwrap();
        State::new(id.clone(), false, id)
    }

    fn ports_stack() -> CommandStack {
        let (shared, cancel) = crate::apps::test_helpers::spawn_station();
        std::mem::forget(cancel);
        let mheard = crate::apps::test_helpers::make_mheard();
        CommandStack::new(vec![Box::new(parser(shared.connector.clone(), mheard))])
    }

    #[test]
    fn the_definitions_name_ports_and_the_mheard_family() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["PORTS", "MHEARD", "MHU", "MHL", "MHV", "MHUV", "MHLV"]);
        assert_eq!(defs.command("p").unwrap().name, "PORTS");
        assert_eq!(defs.command("mh").unwrap().name, "MHEARD");
        assert_eq!(defs.command("mhuv").unwrap().usage(), "MHUV [port]");
        assert!(defs.command("mhx").is_none());
        assert!(defs.help().iter().all(|e| e.category == "Ports"));
    }

    #[tokio::test]
    #[ignore = "usrv-6dh.5.3"]
    async fn ports_and_the_heard_lists_are_worth_their_text() {
        let mut stack = ports_stack();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "ports", &mut state).await,
            vec![
                Response::Output("No ports — protocol engine not attached\n".into()),
                Response::Prompt
            ]
        );
        let empty = commands::cmd_mheard(&crate::apps::test_helpers::make_mheard()).format();
        assert_eq!(
            stack.dispatch(&[], "mh", &mut state).await,
            vec![Response::Output(empty), Response::Prompt]
        );
        for line in ["mhu", "mhl 1", "mhv", "mhuv 2", "mhlv"] {
            let responses = stack.dispatch(&[], line, &mut state).await;
            assert!(
                matches!(&responses[..], [Response::Output(text), Response::Prompt] if text.ends_with('\n')),
                "{line}: {responses:?}"
            );
        }
        assert_eq!(
            stack.dispatch(&[], "mhu x", &mut state).await,
            vec![
                Response::Output("*** MHU: port takes an integer, not \"x\"\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            stack.dispatch(&[], "mhu 0", &mut state).await,
            vec![
                Response::Output("*** MHU: port takes 1..65535, not \"0\"\n".into()),
                Response::Prompt
            ]
        );
    }
}
