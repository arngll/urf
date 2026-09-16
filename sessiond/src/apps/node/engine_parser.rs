// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The commands that read the protocol engine: NODES, ROUTES and
//! LINKS.
//!
//! Design: [session-interface](/docs/design/session-interface.md)
//!
//! The routing tables and the live circuits are the engine's.  usrv
//! reads them for the node's display commands and writes nothing
//! back, so the sysop's ROUTES SET, LOCK and CLEAR have no home here.

use std::sync::Arc;

use async_trait::async_trait;
use winnow::combinator::opt;
use winnow::prelude::*;

use crate::apps::commands;
use crate::apps::format::ResponseFormat;
use crate::apps::session::State;
use crate::core::transport::{Connector, ReadError, Status};
use crate::types::netrom::routing;

use super::command::{CommandParser, HelpEntry};
use super::lex::Token;
use super::text_ui::{Response, ident};

pub(crate) struct EngineParser {
    connector: Arc<dyn Connector>,
}

impl EngineParser {
    pub(crate) fn new(connector: Arc<dyn Connector>) -> Self {
        Self { connector }
    }

    async fn tables(&self, what: &str) -> Result<routing::Tables, String> {
        self.connector.routes().await.map_err(|e| absent(what, &e))
    }

    async fn status(&self) -> Result<Status, String> {
        self.connector.status().await.map_err(|e| absent("links", &e))
    }
}

fn absent(what: &str, why: &ReadError) -> String {
    match why {
        ReadError::NoBackend => format!("No {what} \u{2014} protocol engine not attached\n"),
        ReadError::Failed(reason) => format!("No {what}: {reason}\n"),
    }
}

fn said(text: String) -> Option<Vec<Response>> {
    Some(vec![Response::Output(text), Response::Prompt])
}

#[async_trait]
impl CommandParser for EngineParser {
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        _line: &str,
        _state: &mut State,
    ) -> Option<Vec<Response>> {
        let input = &mut &tokens[1..];
        match &tokens[0] {
            Token::Nodes => {
                let node = opt(ident).parse_next(input).ok().flatten();
                if !input.is_empty() {
                    return said("Usage: NODES [node]\n".to_owned());
                }
                let tables = match self.tables("nodes").await {
                    Ok(tables) => tables,
                    Err(text) => return said(text),
                };
                said(match node {
                    None => commands::cmd_nodes(&tables).format(),
                    Some(name) => commands::cmd_node(&tables, &name)
                        .map_or_else(|| "Not found\n".to_owned(), |routes| routes.format()),
                })
            }
            Token::Links => {
                if !input.is_empty() {
                    return said("Usage: LINKS\n".to_owned());
                }
                match self.status().await {
                    Ok(status) => {
                        said(commands::cmd_links(&status, jiff::Timestamp::now()).format())
                    }
                    Err(text) => said(text),
                }
            }
            Token::Routes => {
                if !input.is_empty() {
                    return said(
                        "The routing tables are the protocol engine's; ROUTES only reads them\n"
                            .to_owned(),
                    );
                }
                match self.tables("routes").await {
                    Ok(tables) => said(commands::cmd_routes(&tables).format()),
                    Err(text) => said(text),
                }
            }
            _ => None,
        }
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        vec![
            HelpEntry::new("LINKS", "Live links and circuits", "NET/ROM"),
            HelpEntry::new("NODES", "NET/ROM nodes", "NET/ROM"),
            HelpEntry::new("ROUTES", "NET/ROM neighbours", "NET/ROM"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::transport::{ConnectError, Endpoint, Established, Unattached};
    use crate::types::netrom::Alias;
    use crate::types::{port, station};
    use bytes::Bytes;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn port(n: u16) -> port::Num {
        port::Num::new(n).unwrap()
    }

    fn quality(q: u8) -> routing::Quality {
        routing::Quality::new(q).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), false, id("N7LEM"))
    }

    /// An engine that knows these tables and has these circuits up.
    pub(super) struct Knowing(pub(super) routing::Tables, pub(super) Status);

    #[async_trait]
    impl Connector for Knowing {
        async fn connect(&self, _: Endpoint) -> Result<Established, ConnectError> {
            Err(ConnectError::NoBackend)
        }

        async fn send_ui(
            &self,
            _: port::Num,
            _: station::Id,
            _: station::Id,
            _: &[station::Id],
            _: Bytes,
        ) -> Result<(), ConnectError> {
            Err(ConnectError::NoBackend)
        }

        async fn send_arngll(
            &self,
            _: port::Num,
            _: crate::types::arngll::Address,
            _: crate::types::arngll::Address,
            _: Option<crate::types::arngll::Address>,
            _: Option<bool>,
            _: Bytes,
        ) -> Result<crate::core::transport::Sent, ConnectError> {
            Err(ConnectError::NoBackend)
        }

        fn ports(&self) -> std::collections::BTreeMap<port::Num, crate::core::transport::Port> {
            std::collections::BTreeMap::new()
        }

        async fn routes(&self) -> Result<routing::Tables, ReadError> {
            Ok(self.0.clone())
        }

        async fn status(&self) -> Result<Status, ReadError> {
            Ok(self.1.clone())
        }

        fn listen(&self, _: Arc<dyn crate::core::session::Router>) {}
    }

    fn dest(station: &str, alias: Option<&str>, via: &str, q: u8, on: u16) -> routing::Destination {
        routing::Destination {
            station: id(station),
            alias: alias.map(|a| Alias::parse(a).unwrap()),
            neighbour: id(via),
            quality: quality(q),
            word: routing::Word::Netrom { obsolescence: 6 },
            port: port(on),
        }
    }

    /// Two neighbours; MELB reachable through both, LEMBBS and a
    /// bare callsign through one.
    pub(super) fn tables() -> routing::Tables {
        routing::Tables {
            destinations: vec![
                dest("VK3XYZ", Some("MELB"), "VK2DOT-2", 192, 1),
                dest("VK3XYZ", Some("MELB"), "VK2ABC", 100, 2),
                dest("N7LEM-1", Some("LEMBBS"), "VK2DOT-2", 200, 1),
                dest("VK4QQQ", None, "VK2DOT-2", 150, 1),
            ],
            neighbours: vec![
                routing::Neighbour {
                    station: id("VK2ABC"),
                    port: port(2),
                    quality: quality(100),
                    locked: false,
                },
                routing::Neighbour {
                    station: id("VK2DOT-2"),
                    port: port(1),
                    quality: quality(192),
                    locked: true,
                },
            ],
        }
    }

    async fn ask(connector: Arc<dyn Connector>, line: &str) -> String {
        let mut parser = EngineParser::new(connector);
        let tokens = super::super::lex::lex(line);
        let responses = parser.dispatch(&tokens, line, &mut test_state()).await.expect("handled");
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[1], Response::Prompt);
        match &responses[0] {
            Response::Output(text) => text.clone(),
            other => panic!("expected output, got {other:?}"),
        }
    }

    pub(super) fn circuits_up() -> Status {
        use crate::core::transport::{Address, CircuitId, CircuitStatus, Protocol};
        let opened = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        Status {
            listeners: Vec::new(),
            circuits: vec![
                CircuitStatus {
                    circuit: CircuitId(9),
                    protocol: Protocol::Netrom,
                    remote: Address::Station(id("VK3XYZ")),
                    local: Address::Station(id("N7LEM")),
                    user: Some(id("VK3XYZ-5")),
                    port: None,
                    opened: opened + jiff::SignedDuration::from_secs(30),
                    inbound: false,
                },
                CircuitStatus {
                    circuit: CircuitId(7),
                    protocol: Protocol::Ax25,
                    remote: Address::Station(id("VK2DOT-2")),
                    local: Address::Station(id("N7LEM")),
                    user: None,
                    port: Some(port(1)),
                    opened,
                    inbound: true,
                },
            ],
        }
    }

    #[test]
    fn links_lists_the_engines_circuits_in_order_with_their_age() {
        let opened = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let now = opened + jiff::SignedDuration::from_secs(5 * 60 + 12);
        assert_eq!(
            commands::cmd_links(&circuits_up(), now).format(),
            "Links:\n\
             7 VK2DOT-2 N7LEM AX.25 P=1 Uplink 00:05:12\n\
             9 VK3XYZ N7LEM NET/ROM U=VK3XYZ-5 Downlink 00:04:42\n"
        );
        assert_eq!(commands::cmd_links(&Status::default(), now).format(), "Links:\n  (none)\n");
    }

    #[tokio::test]
    async fn links_reads_the_engines_status() {
        let text = ask(Arc::new(Knowing(routing::Tables::default(), circuits_up())), "LINKS").await;
        assert!(text.starts_with("Links:\n7 VK2DOT-2 N7LEM AX.25 P=1 Uplink "), "{text}");
        assert_eq!(
            ask(Arc::new(Unattached), "LINKS").await,
            "No links \u{2014} protocol engine not attached\n"
        );
    }

    #[tokio::test]
    async fn nodes_lists_every_node_the_engine_knows_once_in_columns() {
        assert_eq!(
            ask(Arc::new(Knowing(tables(), Status::default())), "NODES").await,
            "Nodes:\nLEMBBS:N7LEM-1  MELB:VK3XYZ     VK4QQQ\n"
        );
    }

    #[tokio::test]
    async fn nodes_names_the_routes_to_one_node_best_first() {
        let expected = "Routes to MELB:VK3XYZ\n> 192 6 1 VK2DOT-2\n  100 6 2 VK2ABC\n";
        assert_eq!(
            ask(Arc::new(Knowing(tables(), Status::default())), "NODES MELB").await,
            expected
        );
        assert_eq!(
            ask(Arc::new(Knowing(tables(), Status::default())), "NODES vk3xyz").await,
            expected
        );
        assert_eq!(
            ask(Arc::new(Knowing(tables(), Status::default())), "NODES VK9NON").await,
            "Not found\n"
        );
    }

    #[tokio::test]
    async fn nodes_says_how_far_and_how_slow_an_inp3_route_is() {
        let mut tables = tables();
        tables.destinations.push(routing::Destination {
            word: routing::Word::Inp3 { hops: 2, rtt: std::time::Duration::from_millis(1230) },
            ..dest("VK3XYZ", Some("MELB"), "VK2DOT-2", 250, 1)
        });
        assert_eq!(
            ask(Arc::new(Knowing(tables, Status::default())), "NODES MELB").await,
            "Routes to MELB:VK3XYZ\n> 250 - 1 VK2DOT-2 INP3 hops 2 rtt 1230 ms\n  192 6 1 VK2DOT-2\n  100 6 2 VK2ABC\n"
        );
    }

    #[tokio::test]
    async fn routes_lists_the_neighbours_with_how_many_nodes_each_reaches() {
        assert_eq!(
            ask(Arc::new(Knowing(tables(), Status::default())), "ROUTES").await,
            "Routes:\n1 VK2DOT-2 192 3!\n2 VK2ABC 100 1\n"
        );
    }

    #[tokio::test]
    async fn an_engine_that_knows_nothing_says_so() {
        let empty = Arc::new(Knowing(routing::Tables::default(), Status::default()));
        assert_eq!(ask(empty.clone(), "NODES").await, "Nodes:\n  (none)\n");
        assert_eq!(ask(empty, "ROUTES").await, "Routes:\n  (none)\n");
    }

    #[tokio::test]
    async fn without_an_engine_the_tables_are_absent_not_empty() {
        assert_eq!(
            ask(Arc::new(Unattached), "NODES").await,
            "No nodes \u{2014} protocol engine not attached\n"
        );
        assert_eq!(
            ask(Arc::new(Unattached), "ROUTES").await,
            "No routes \u{2014} protocol engine not attached\n"
        );
    }

    #[tokio::test]
    async fn the_tables_are_read_only_here() {
        assert_eq!(
            ask(Arc::new(Knowing(tables(), Status::default())), "ROUTES VK2DOT-2 1 100").await,
            "The routing tables are the protocol engine's; ROUTES only reads them\n"
        );
    }

    #[tokio::test]
    async fn other_commands_pass_through() {
        let mut parser = EngineParser::new(Arc::new(Unattached));
        let tokens = vec![Token::Ident("XYZZY".into())];
        assert!(parser.dispatch(&tokens, "XYZZY", &mut test_state()).await.is_none());
    }
}

/// The commands that read the protocol engine, as definitions.
#[allow(dead_code)]
pub(crate) const DEFINITIONS: &str = include_str!("definitions/engine.kdl");

/// The definitions parser for NODES, LINKS and ROUTES.
#[allow(dead_code)]
pub(crate) fn parser(
    connector: Arc<dyn Connector>,
) -> super::definitions_parser::DefinitionsParser {
    let _ = connector;
    super::definitions_parser::DefinitionsParser::new(
        crate::apps::command::definitions::Definitions::parse(DEFINITIONS)
            .expect("the engine definitions are checked by their test"),
    )
}

#[cfg(test)]
mod defined {
    use super::tests::{Knowing, circuits_up, tables};
    use super::*;
    use crate::apps::command::definitions::Definitions;
    use crate::apps::node::command::CommandStack;
    use crate::core::transport::Unattached;
    use crate::types::station;

    fn test_state() -> State {
        State::new(
            station::Id::parse("N7LEM").unwrap(),
            false,
            station::Id::parse("N7LEM").unwrap(),
        )
    }

    async fn ask(connector: Arc<dyn Connector>, line: &str) -> Vec<Response> {
        let mut stack = CommandStack::new(vec![Box::new(parser(connector))]);
        stack.dispatch(&[], line, &mut test_state()).await
    }

    fn said(text: &str) -> Vec<Response> {
        vec![Response::Output(text.to_owned()), Response::Prompt]
    }

    #[test]
    fn the_definitions_name_nodes_links_and_routes() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["NODES", "LINKS", "ROUTES"]);
        assert_eq!(defs.command("n").unwrap().usage(), "N[ODES] [node]");
        assert_eq!(defs.command("r").unwrap().usage(), "R[OUTES]");
        assert_eq!(defs.command("links").unwrap().name, "LINKS");
        assert!(defs.command("link").is_none());
        assert!(defs.help().iter().all(|e| e.category == "NET/ROM"));
    }

    #[tokio::test]
    #[ignore = "usrv-6dh.5.3"]
    async fn the_engine_is_read_for_nodes_routes_and_links() {
        let knowing: Arc<dyn Connector> = Arc::new(Knowing(tables(), circuits_up()));
        assert_eq!(
            ask(knowing.clone(), "NODES").await,
            said("Nodes:\nLEMBBS:N7LEM-1  MELB:VK3XYZ     VK4QQQ\n")
        );
        let expected = "Routes to MELB:VK3XYZ\n> 192 6 1 VK2DOT-2\n  100 6 2 VK2ABC\n";
        assert_eq!(ask(knowing.clone(), "n melb").await, said(expected));
        assert_eq!(ask(knowing.clone(), "NODES vk3xyz").await, said(expected));
        assert_eq!(ask(knowing.clone(), "NODES VK9NON").await, said("Not found\n"));
        assert_eq!(
            ask(knowing.clone(), "ROUTES").await,
            said("Routes:\n1 VK2DOT-2 192 3!\n2 VK2ABC 100 1\n")
        );
        let [Response::Output(links), Response::Prompt] = &ask(knowing.clone(), "links").await[..]
        else {
            panic!("links")
        };
        assert!(links.starts_with("Links:\n7 VK2DOT-2 N7LEM AX.25 P=1 Uplink "), "{links}");
        assert_eq!(ask(knowing.clone(), "nodes a b").await, said("*** Usage: N[ODES] [node]\n"));
        assert_eq!(ask(knowing, "routes VK2DOT-2 1 100").await, said("*** Usage: R[OUTES]\n"));
    }

    #[tokio::test]
    #[ignore = "usrv-6dh.5.3"]
    async fn without_an_engine_the_tables_are_absent() {
        let unattached: Arc<dyn Connector> = Arc::new(Unattached);
        assert_eq!(
            ask(unattached.clone(), "NODES").await,
            said("No nodes \u{2014} protocol engine not attached\n")
        );
        assert_eq!(
            ask(unattached.clone(), "ROUTES").await,
            said("No routes \u{2014} protocol engine not attached\n")
        );
        assert_eq!(
            ask(unattached, "LINKS").await,
            said("No links \u{2014} protocol engine not attached\n")
        );
    }
}
