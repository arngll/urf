// SPDX-License-Identifier: ISC

//! The station's tables, `definitions/station.kdl` bound to
//! StationCommands: PORTS renders the protocol engine's port set,
//! empty while no backend is attached; the MHEARD family reads the
//! heard-stations store; NODES, ROUTES and LINKS read the engine.
//! The routing tables and the live circuits are the engine's: sessiond
//! reads them and writes nothing back, so the sysop's ROUTES SET,
//! LOCK and CLEAR have no home here.
//!
//! Design: [session-interface](/docs/sessiond/design/session-interface.md),
//! [command-definitions](/docs/ubbnode/design/command-definitions.md)

use crate::definitions::Binding;
use async_trait::async_trait;
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::LazyLock;

use crate::command;
use crate::command::eval::Commands;
use crate::command::eval::Evaluated;
use crate::command::format::ResponseFormat;
use crate::commands;
use crate::definitions::Diagnostic;
use crate::definitions::Invocation;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::session::State;
use urf::transport::Connector;
use urf::transport::EngineError;
use urf::types::netrom::routing;
use urf::types::port;

/// The station's commands, as definitions.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/station.kdl");

/// The definitions, parsed once for the binary.
pub(crate) fn definitions() -> &'static Binding<StationCommands> {
    static PARSED: LazyLock<Binding<StationCommands>> =
        LazyLock::new(|| Binding::compiled_in(DEFINITIONS));
    &PARSED
}

/// What the station's commands run against.
pub(crate) struct StationHandles {
    pub clock: urf::types::time::Clock,
    pub timezone: jiff::tz::TimeZone,
    pub connector: Arc<dyn Connector>,
    pub mheard: crate::store::mheard::Handle,
}

/// Whose clock a heard list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clock {
    Utc,
    Local,
}

/// What the station's commands do, one variant per operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StationCommands {
    Ports,
    Heard { port: Option<port::Num> },
    HeardSince { clock: Clock, verbose: bool, port: Option<port::Num> },
    Nodes { node: Option<String> },
    Links,
    Routes,
}

const PORT: &[Reads] = &[Reads::optional("port", ValueType::Int)];

const SIGNATURES: &[Signature] = &[
    Signature { operation: "ports", params: &[], quals: &[] },
    Signature { operation: "mheard", params: PORT, quals: &[] },
    Signature { operation: "mhu", params: PORT, quals: &[] },
    Signature { operation: "mhl", params: PORT, quals: &[] },
    Signature { operation: "mhv", params: PORT, quals: &[] },
    Signature { operation: "mhuv", params: PORT, quals: &[] },
    Signature { operation: "mhlv", params: PORT, quals: &[] },
    Signature {
        operation: "nodes",
        params: &[Reads::optional("node", ValueType::Word)],
        quals: &[],
    },
    Signature { operation: "links", params: &[], quals: &[] },
    Signature { operation: "routes", params: &[], quals: &[] },
];

/// The PORTS listing: one line per port the engine offers, or a word
/// on why there are none.
fn ports_listing(ports: &std::collections::BTreeMap<port::Num, urf::transport::Port>) -> String {
    if ports.is_empty() {
        return "No ports — protocol engine not attached\n".to_string();
    }
    let mut out = String::from("Ports:\n");
    for p in ports.values() {
        let station = p.station.as_ref().map_or_else(|| "-".to_string(), ToString::to_string);
        // The loopback is on no modem and no channel, which is what
        // makes it the loopback.
        let where_at = if p.modem.is_empty() && p.channel.is_empty() {
            "-".to_string()
        } else {
            format!("{}:{}", p.modem, p.channel)
        };
        let _ = writeln!(out, "{:>3} {:<8} {:<9} {where_at}", p.num, p.name, station);
    }
    out
}

fn absent(what: &str, why: &EngineError) -> String {
    match why {
        EngineError::NoBackend => format!("No {what} \u{2014} protocol engine not attached\n"),
        EngineError::Failed(reason) => format!("No {what}: {reason}\n"),
    }
}

async fn tables(connector: &dyn Connector, what: &str) -> Result<routing::Tables, String> {
    connector.routes().await.map_err(|e| absent(what, &e))
}

/// The port a heard-list command was given, when it was; the
/// definition bounds it.
fn port_of(bound: &Invocation<'_>) -> Result<Option<port::Num>, Diagnostic> {
    Ok(bound.int_opt("port")?.and_then(|n| port::Num::new(u16::try_from(n).ok()?)))
}

fn heard_on(
    context: &StationHandles,
    port: Option<port::Num>,
) -> Result<Vec<command::MheardEntry>, String> {
    let ports = context.connector.ports();
    let named = match port {
        None => None,
        Some(num) => Some(
            urf::transport::named(&ports, num)
                .ok_or_else(|| format!("*** there is no port {num}\n"))?,
        ),
    };
    Ok(commands::cmd_mheard_ext(&context.mheard, named))
}

fn heard(
    clock: Clock,
    verbose: bool,
    bound: &Invocation<'_>,
) -> Result<StationCommands, Diagnostic> {
    Ok(StationCommands::HeardSince { clock, verbose, port: port_of(bound)? })
}

impl Bound for StationCommands {
    const NAME: &'static str = "StationCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        Ok(match operation {
            "ports" => Self::Ports,
            "mheard" => Self::Heard { port: port_of(bound)? },
            "mhu" => heard(Clock::Utc, false, bound)?,
            "mhl" => heard(Clock::Local, false, bound)?,
            "mhv" => heard(Clock::Local, true, bound)?,
            "mhuv" => heard(Clock::Utc, true, bound)?,
            "mhlv" => heard(Clock::Local, true, bound)?,
            "nodes" => Self::Nodes { node: bound.word_opt("node")? },
            "links" => Self::Links,
            "routes" => Self::Routes,
            other => return Err(Diagnostic::Unknown(other.to_owned())),
        })
    }
}

#[async_trait]
impl Commands for StationCommands {
    type Context = StationHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Ports => Ok(Evaluated::text(ports_listing(&context.connector.ports()))),
            Self::Heard { port } => Ok(Evaluated::text(match heard_on(context, port) {
                Ok(entries) => {
                    command::MheardDisplay { entries, now: context.clock.now() }.format()
                }
                Err(said) => said,
            })),
            Self::HeardSince { clock, verbose, port } => {
                let entries = match heard_on(context, port) {
                    Ok(entries) => entries,
                    Err(said) => return Ok(Evaluated::text(said)),
                };
                let tz = match clock {
                    Clock::Utc => jiff::tz::TimeZone::UTC,
                    Clock::Local => context.timezone.clone(),
                };
                Ok(Evaluated::text(command::MheardExtDisplay { entries, tz, verbose }.format()))
            }
            Self::Nodes { node } => {
                Ok(Evaluated::text(match tables(&*context.connector, "nodes").await {
                    Err(why) => why,
                    Ok(tables) => match node {
                        None => commands::cmd_nodes(&tables).format(),
                        Some(name) => commands::cmd_node(&tables, &name)
                            .map_or_else(|| "Not found\n".to_owned(), |routes| routes.format()),
                    },
                }))
            }
            Self::Links => Ok(Evaluated::text(match context.connector.status().await {
                Ok(status) => commands::cmd_links(&status, context.clock.now()).format(),
                Err(why) => absent("links", &why),
            })),
            Self::Routes => {
                Ok(Evaluated::text(match tables(&*context.connector, "routes").await {
                    Ok(tables) => commands::cmd_routes(&tables).format(),
                    Err(why) => why,
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::definitions_parser::DefinitionsParser;
    use crate::command::stack::CommandStack;
    use crate::definitions::Definitions;
    use crate::node::text_ui::Response;
    use crate::session::Proven;
    use bytes::Bytes;
    use urf::transport::Endpoint;
    use urf::transport::EngineError;
    use urf::transport::Established;
    use urf::transport::Status;
    use urf::transport::Unattached;
    use urf::types::netrom::Alias;
    use urf::types::station;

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
        State::new(id("N7LEM"), Proven::Nothing, id("N7LEM"))
    }

    /// An engine that knows these tables and has these circuits up.
    struct Knowing(routing::Tables, Status);

    #[async_trait]
    impl Connector for Knowing {
        async fn connect(&self, _: Endpoint) -> Result<Established, EngineError> {
            Err(EngineError::NoBackend)
        }

        async fn send_ui(
            &self,
            _: &port::Name,
            _: station::Id,
            _: station::Id,
            _: &[station::Id],
            _: Bytes,
        ) -> Result<(), EngineError> {
            Err(EngineError::NoBackend)
        }

        fn ports(&self) -> std::collections::BTreeMap<port::Num, urf::transport::Port> {
            std::collections::BTreeMap::new()
        }

        async fn routes(&self) -> Result<routing::Tables, EngineError> {
            Ok(self.0.clone())
        }

        async fn status(&self) -> Result<Status, EngineError> {
            Ok(self.1.clone())
        }

        fn listen(&self, _: Arc<dyn urf::transport::Router>) {}
    }

    fn dest(
        station: &str,
        alias: Option<&str>,
        via: &str,
        q: u8,
        on: &str,
    ) -> routing::Destination {
        routing::Destination {
            station: id(station),
            alias: alias.map(|a| Alias::parse(a).unwrap()),
            neighbor: id(via),
            quality: quality(q),
            word: routing::Word::Netrom { obsolescence: 6 },
            port: port::Name::parse(on).unwrap(),
        }
    }

    /// Two neighbors; MELB reachable through both, LEMBBS and a
    /// bare callsign through one.
    fn tables() -> routing::Tables {
        routing::Tables {
            destinations: vec![
                dest("VK3XYZ", Some("MELB"), "VK2DOT-2", 192, "vhf0"),
                dest("VK3XYZ", Some("MELB"), "VK2ABC", 100, "vhf1"),
                dest("N7LEM-1", Some("LEMBBS"), "VK2DOT-2", 200, "vhf0"),
                dest("VK4QQQ", None, "VK2DOT-2", 150, "vhf0"),
            ],
            neighbors: vec![
                routing::Neighbor {
                    station: id("VK2ABC"),
                    port: urf::types::port::Name::parse("vhf1").unwrap(),
                    quality: quality(100),
                    locked: false,
                },
                routing::Neighbor {
                    station: id("VK2DOT-2"),
                    port: urf::types::port::Name::parse("vhf0").unwrap(),
                    quality: quality(192),
                    locked: true,
                },
            ],
        }
    }

    fn circuits_up() -> Status {
        use urf::transport::Address;
        use urf::transport::CircuitId;
        use urf::transport::CircuitStatus;
        use urf::transport::Protocol;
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
                    port: Some(urf::types::port::Name::parse("vhf0").unwrap()),
                    opened,
                    inbound: true,
                },
            ],
        }
    }

    fn stack(connector: Arc<dyn Connector>) -> CommandStack {
        let handles = StationHandles {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_800_000_312, 0)),
            timezone: jiff::tz::TimeZone::get("US/Eastern").unwrap(),
            connector,
            mheard: crate::test_helpers::make_mheard(),
        };
        let parser =
            DefinitionsParser::<StationCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        CommandStack::new(vec![Box::new(parser)])
    }

    async fn ask(connector: Arc<dyn Connector>, line: &str) -> Vec<Response> {
        stack(connector).dispatch(line, &mut test_state()).await
    }

    fn said(text: &str) -> Vec<Response> {
        vec![Response::Output(text.to_owned())]
    }

    #[test]
    fn the_definitions_are_held_to_the_command_set() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        assert_eq!(defs.binds(), Some("StationCommands"));
        assert_eq!(defs.aligned_with(StationCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["PORTS", "MHEARD", "MHU", "MHL", "MHV", "MHUV", "MHLV", "NODES", "LINKS", "ROUTES"]
        );
        assert_eq!(defs.command("p").unwrap().name, "PORTS");
        assert_eq!(defs.command("mh").unwrap().name, "MHEARD");
        assert_eq!(defs.command("mhuv").unwrap().usage(), "MHUV [port]");
        assert_eq!(defs.command("n").unwrap().usage(), "N[ODES] [node]");
        assert_eq!(defs.command("r").unwrap().usage(), "R[OUTES]");
        assert_eq!(defs.command("l").unwrap().name, "LINKS");
    }

    #[test]
    fn a_call_binds_to_its_typed_command() {
        let defs = Definitions::parse(DEFINITIONS).unwrap();
        let bound = |line: &str| {
            let bound = defs.resolve(line).unwrap();
            StationCommands::bind(&bound.verb.bind, &bound).unwrap()
        };
        assert_eq!(bound("p"), StationCommands::Ports);
        assert_eq!(bound("mh"), StationCommands::Heard { port: None });
        assert_eq!(bound("mh 3"), StationCommands::Heard { port: Some(port(3)) });
        assert_eq!(
            bound("mhuv 2"),
            StationCommands::HeardSince { clock: Clock::Utc, verbose: true, port: Some(port(2)) }
        );
        assert_eq!(
            bound("mhl"),
            StationCommands::HeardSince { clock: Clock::Local, verbose: false, port: None }
        );
        assert_eq!(bound("n melb"), StationCommands::Nodes { node: Some("melb".into()) });
        assert_eq!(bound("links"), StationCommands::Links);
    }

    #[test]
    fn ports_lists_each_port_with_its_name_callsign_modem_and_channel() {
        let port = |num: u16, name: &str, station: Option<&str>, modem: &str, channel: &str| {
            (
                port::Num::new(num).unwrap(),
                urf::transport::Port {
                    num: port::Num::new(num).unwrap(),
                    name: urf::types::port::Name::parse(name).unwrap(),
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
    async fn ports_and_the_heard_lists_are_worth_their_text() {
        let unattached: Arc<dyn Connector> = Arc::new(Unattached);
        assert_eq!(
            ask(unattached.clone(), "ports").await,
            said("No ports — protocol engine not attached\n")
        );
        for line in ["mh", "mhu", "mhv", "mhlv"] {
            assert_eq!(ask(unattached.clone(), line).await, said("MHeard: (none)\n"));
        }
        for (line, port) in [("mhl 1", 1), ("mhuv 2", 2)] {
            assert_eq!(
                ask(unattached.clone(), line).await,
                said(&format!("*** there is no port {port}\n"))
            );
        }
        assert_eq!(
            ask(unattached.clone(), "mhu x").await,
            said("*** MHU: port takes an integer, not \"x\"\n")
        );
        assert_eq!(
            ask(unattached, "mhu 0").await,
            said("*** MHU: port takes 1..65535, not \"0\"\n")
        );
    }

    #[test]
    fn links_lists_the_engines_circuits_in_order_with_their_age() {
        let opened = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        let now = opened + jiff::SignedDuration::from_secs(5 * 60 + 12);
        assert_eq!(
            commands::cmd_links(&circuits_up(), now).format(),
            "Links:\n\
             7 VK2DOT-2 N7LEM AX.25 P=vhf0 IN 00:05:12\n\
             9 VK3XYZ N7LEM NET/ROM U=VK3XYZ-5 OUT 00:04:42\n"
        );
        assert_eq!(commands::cmd_links(&Status::default(), now).format(), "Links:\n  (none)\n");
    }

    #[tokio::test]
    async fn mheard_takes_a_port_by_number_as_linbpq_does() {
        let mheard = crate::test_helpers::make_mheard();
        for (call, port) in [("N7LEM", "vhf0"), ("W1AW", "udp0")] {
            mheard
                .update(&crate::types::mheard::Heard {
                    id: id(call),
                    port: Some(port::Name::parse(port).unwrap()),
                    mode: crate::types::mheard::Mode::Packet,
                    timestamp: jiff::Timestamp::constant(1_700_000_000, 0),
                    digis: vec![],
                    frequency: None,
                    locator: None,
                })
                .unwrap();
        }
        let mut context = StationHandles {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_312, 0)),
            timezone: jiff::tz::TimeZone::UTC,
            connector: Arc::new(crate::test_helpers::Double::offering()),
            mheard,
        };
        let mut state = test_state();
        for (port, expected) in [
            (1, "MHeard:\n  N7LEM      pkt  Port=vhf0 00:05:12 Pkts=1\n"),
            (3, "MHeard:\n  W1AW       pkt  Port=udp0 00:05:12 Pkts=1\n"),
            (9, "*** there is no port 9\n"),
        ] {
            let heard = StationCommands::Heard { port: port::Num::new(port) };
            assert_eq!(heard.run(&mut context, &mut state).await, Ok(Evaluated::text(expected)));
        }
    }

    #[tokio::test]
    async fn heard_lists_use_the_supplied_clock_and_timezone() {
        let mheard = crate::test_helpers::make_mheard();
        mheard
            .update(&crate::types::mheard::Heard {
                id: id("N7LEM"),
                port: Some(urf::types::port::Name::parse("vhf0").unwrap()),
                mode: crate::types::mheard::Mode::Packet,
                timestamp: jiff::Timestamp::constant(1_700_000_000, 0),
                digis: vec![],
                frequency: None,
                locator: None,
            })
            .unwrap();
        let mut context = StationHandles {
            clock: urf::types::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_312, 0)),
            timezone: jiff::tz::TimeZone::get("US/Eastern").unwrap(),
            connector: Arc::new(Unattached),
            mheard,
        };
        let mut state = test_state();
        for (command, expected) in [
            (
                StationCommands::Heard { port: None },
                "MHeard:\n  N7LEM      pkt  Port=vhf0 00:05:12 Pkts=1\n",
            ),
            (
                StationCommands::HeardSince { clock: Clock::Utc, verbose: false, port: None },
                "MHeard (UTC):\n  N7LEM      pkt  Port=vhf0 2023-11-14 22:13:20\n",
            ),
            (
                StationCommands::HeardSince { clock: Clock::Local, verbose: true, port: None },
                "MHeard (US/Eastern verbose):\n  N7LEM      pkt  Port=vhf0 2023-11-14 17:13:20 Pkts=1\n",
            ),
        ] {
            assert_eq!(command.run(&mut context, &mut state).await, Ok(Evaluated::text(expected)));
        }
    }

    #[tokio::test]
    async fn the_engine_is_read_for_nodes_routes_and_links() {
        let knowing: Arc<dyn Connector> = Arc::new(Knowing(tables(), circuits_up()));
        assert_eq!(
            ask(knowing.clone(), "NODES").await,
            said("Nodes:\nLEMBBS:N7LEM-1  MELB:VK3XYZ     VK4QQQ\n")
        );
        let expected = "Routes to MELB:VK3XYZ\n> 192 6 vhf0 VK2DOT-2\n  100 6 vhf1 VK2ABC\n";
        assert_eq!(ask(knowing.clone(), "n melb").await, said(expected));
        assert_eq!(ask(knowing.clone(), "NODES vk3xyz").await, said(expected));
        assert_eq!(ask(knowing.clone(), "NODES VK9NON").await, said("Not found\n"));
        assert_eq!(
            ask(knowing.clone(), "ROUTES").await,
            said("Routes:\nvhf0 VK2DOT-2 192 3!\nvhf1 VK2ABC 100 1\n")
        );
        assert_eq!(
            ask(knowing.clone(), "links").await,
            said(concat!(
                "Links:\n7 VK2DOT-2 N7LEM AX.25 P=vhf0 IN 00:05:12\n",
                "9 VK3XYZ N7LEM NET/ROM U=VK3XYZ-5 OUT 00:04:42\n"
            ))
        );
        assert_eq!(ask(knowing.clone(), "nodes a b").await, said("*** Usage: N[ODES] [node]\n"));
        assert_eq!(ask(knowing, "routes VK2DOT-2 1 100").await, said("*** Usage: R[OUTES]\n"));
    }

    #[tokio::test]
    async fn nodes_says_how_far_and_how_slow_an_inp3_route_is() {
        let mut tables = tables();
        tables.destinations.push(routing::Destination {
            word: routing::Word::Inp3 { hops: 2, rtt: std::time::Duration::from_millis(1230) },
            ..dest("VK3XYZ", Some("MELB"), "VK2DOT-2", 250, "vhf1")
        });
        assert_eq!(
            ask(Arc::new(Knowing(tables, Status::default())), "NODES MELB").await,
            said(
                "Routes to MELB:VK3XYZ\n> 250 - vhf1 VK2DOT-2 INP3 hops 2 rtt 1230 ms\n  192 6 vhf0 VK2DOT-2\n  100 6 vhf1 VK2ABC\n"
            )
        );
    }

    #[tokio::test]
    async fn an_engine_that_knows_nothing_says_so() {
        let empty: Arc<dyn Connector> =
            Arc::new(Knowing(routing::Tables::default(), Status::default()));
        assert_eq!(ask(empty.clone(), "NODES").await, said("Nodes:\n  (none)\n"));
        assert_eq!(ask(empty, "ROUTES").await, said("Routes:\n  (none)\n"));
    }

    #[tokio::test]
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
