// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! The commands that read the protocol engine: NODES and ROUTES.
//!
//! Design: [session-interface](/docs/design/session-interface.md)
//!
//! The routing tables are the engine's.  usrv reads them for the
//! node's display commands and writes nothing back, so the sysop's
//! ROUTES SET, LOCK and CLEAR have no home here.

use std::sync::Arc;

use async_trait::async_trait;
use winnow::combinator::opt;
use winnow::prelude::*;

use crate::apps::commands;
use crate::apps::format::ResponseFormat;
use crate::apps::session::State;
use crate::core::transport::{Connector, ReadError};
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
        match self.connector.routes().await {
            Ok(tables) => Ok(tables),
            Err(ReadError::NoBackend) => {
                Err(format!("No {what} \u{2014} protocol engine not attached\n"))
            }
            Err(e) => Err(format!("No {what}: {e}\n")),
        }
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
    use std::collections::BTreeSet;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn port(n: u8) -> port::Num {
        port::Num::new(n).unwrap()
    }

    fn quality(q: u8) -> routing::Quality {
        routing::Quality::new(q).unwrap()
    }

    fn test_state() -> State {
        State::new(id("N7LEM"), false, id("N7LEM"))
    }

    /// An engine that knows these tables and nothing else.
    struct Knowing(routing::Tables);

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

        fn ports(&self) -> BTreeSet<port::Num> {
            BTreeSet::new()
        }

        async fn routes(&self) -> Result<routing::Tables, ReadError> {
            Ok(self.0.clone())
        }

        fn listen(&self, _: Arc<dyn crate::core::session::Router>) {}
    }

    fn dest(station: &str, alias: Option<&str>, via: &str, q: u8, on: u8) -> routing::Destination {
        routing::Destination {
            station: id(station),
            alias: alias.map(|a| Alias::parse(a).unwrap()),
            neighbour: id(via),
            quality: quality(q),
            obsolescence: 6,
            port: port(on),
        }
    }

    /// Two neighbours; MELB reachable through both, LEMBBS and a
    /// bare callsign through one.
    fn tables() -> routing::Tables {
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

    #[tokio::test]
    async fn nodes_lists_every_node_the_engine_knows_once_in_columns() {
        assert_eq!(
            ask(Arc::new(Knowing(tables())), "NODES").await,
            "Nodes:\nLEMBBS:N7LEM-1  MELB:VK3XYZ     VK4QQQ\n"
        );
    }

    #[tokio::test]
    async fn nodes_names_the_routes_to_one_node_best_first() {
        let expected = "Routes to MELB:VK3XYZ\n> 192 6 1 VK2DOT-2\n  100 6 2 VK2ABC\n";
        assert_eq!(ask(Arc::new(Knowing(tables())), "NODES MELB").await, expected);
        assert_eq!(ask(Arc::new(Knowing(tables())), "NODES vk3xyz").await, expected);
        assert_eq!(ask(Arc::new(Knowing(tables())), "NODES VK9NON").await, "Not found\n");
    }

    #[tokio::test]
    async fn routes_lists_the_neighbours_with_how_many_nodes_each_reaches() {
        assert_eq!(
            ask(Arc::new(Knowing(tables())), "ROUTES").await,
            "Routes:\n1 VK2DOT-2 192 3!\n2 VK2ABC 100 1\n"
        );
    }

    #[tokio::test]
    async fn an_engine_that_knows_nothing_says_so() {
        let empty = Arc::new(Knowing(routing::Tables::default()));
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
            ask(Arc::new(Knowing(tables())), "ROUTES VK2DOT-2 1 100").await,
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
