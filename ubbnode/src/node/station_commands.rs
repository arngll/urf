// SPDX-License-Identifier: ISC

//! The commands that show the station's tables, which bind
//! `definitions/station.kdl` to StationCommands.  PORTS lists packetd's
//! ports, and lists none while packetd is not attached.  The MHEARD
//! commands read stationd's heard list.  NODES, ROUTES and LINKS read
//! packetd, which owns the routing tables and the live circuits.  The node
//! only reads those, so the sysop has no ROUTES SET, LOCK or CLEAR here.
//!
//! Design: [session-wiring](/docs/stationd/design/session-wiring.md),
//! [command-definitions](/docs/ubbnode/design/command-definitions.md)

use crate::definitions::Binding;
use crate::definitions::parsed_once;
use async_trait::async_trait;
use bstr::BString;
use std::fmt::Write as _;
use std::sync::Arc;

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
use crate::node::network_commands::{absent, listed, route_to};
use crate::node::network_listings;
use crate::session::State;
use urf::packetd::Networks;
use urf::port;

/// The definitions of the station's commands.
pub(crate) const DEFINITIONS: &str = include_str!("definitions/station.kdl");

parsed_once! {
    /// The definitions, parsed once per process.
    pub(crate) fn definitions() -> Binding<StationCommands> = DEFINITIONS;
}

/// What the station's commands run against.
pub(crate) struct StationHandles {
    pub clock: urf::time::Clock,
    pub timezone: jiff::tz::TimeZone,
    pub packet: Arc<urf::packetd::Protocol>,
    pub config: Arc<urf_config::Config>,
    pub mheard: urf::stationd::heard::List,
}

/// The timezone in which a heard list is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clock {
    Utc,
    Local,
}

/// The station's operations, one variant for each that its definitions
/// bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StationCommands {
    Ports,
    Heard { port: Option<port::Num> },
    HeardSince { clock: Clock, verbose: bool, port: Option<port::Num> },
    Nodes { node: Option<BString> },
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

/// The PORTS listing: one line for each port packetd offers, or a message
/// if there are none.
fn ports_listing(ports: &std::collections::BTreeMap<port::Num, urf::transport::Port>) -> String {
    if ports.is_empty() {
        return "No ports — packetd not attached\n".to_string();
    }
    let mut out = String::from("Ports:\n");
    for p in ports.values() {
        let _ = writeln!(out, "{:>3} {}", p.num, p.name);
    }
    out
}

/// The port given to a heard-list command, if any.  The definition limits
/// its range.
fn port_of(bound: &Invocation<'_>) -> Result<Option<port::Num>, Diagnostic> {
    Ok(bound.int_opt("port")?.and_then(|n| port::Num::new(u16::try_from(n).ok()?)))
}

async fn heard_on(
    context: &StationHandles,
    port: Option<port::Num>,
) -> Result<Vec<urf::stationd::heard::Entry>, String> {
    let ports = context.packet.ports();
    let named = match port {
        None => None,
        Some(num) => Some(
            urf::transport::named(&ports, num)
                .ok_or_else(|| format!("*** there is no port {num}\n"))?,
        ),
    };
    commands::cmd_mheard_ext(&context.mheard, named)
        .await
        .ok_or_else(|| "The heard list is not available.\n".to_owned())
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
            other => return Err(Diagnostic::unknown(other)),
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
            Self::Ports => Ok(Evaluated::text(ports_listing(&context.packet.ports()))),
            Self::Heard { port } => Ok(Evaluated::text(match heard_on(context, port).await {
                Ok(entries) => {
                    command::MheardDisplay { entries, now: context.clock.now() }.format()
                }
                Err(said) => said.into(),
            })),
            Self::HeardSince { clock, verbose, port } => {
                let entries = match heard_on(context, port).await {
                    Ok(entries) => entries,
                    Err(said) => return Ok(Evaluated::text(said)),
                };
                let tz = match clock {
                    Clock::Utc => jiff::tz::TimeZone::UTC,
                    Clock::Local => context.timezone.clone(),
                };
                Ok(Evaluated::text(command::MheardExtDisplay { entries, tz, verbose }.format()))
            }
            Self::Nodes { node: None } => {
                let nodes =
                    |networks: &Networks| network_listings::nodes(networks, &context.config);
                Ok(listed(&context.packet, "nodes", nodes).await)
            }
            Self::Nodes { node: Some(name) } => {
                let route = |networks: &Networks| {
                    route_to(network_listings::node(networks, &context.config, &name))
                };
                Ok(listed(&context.packet, "nodes", route).await)
            }
            Self::Links => Ok(Evaluated::text(match context.packet.status().await {
                Ok(status) => commands::cmd_links(&status, context.clock.now()).format(),
                Err(why) => absent("links", &why).into(),
            })),
            Self::Routes => {
                let routes =
                    |networks: &Networks| network_listings::routes(networks, &context.config);
                Ok(listed(&context.packet, "routes", routes).await)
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
    use crate::test_util::{config_with_every_network, every_network, test_state};

    use urf::netrom::Alias;
    use urf::netrom::routing;
    use urf::station::testing::id;
    use urf::stationd::heard::List;
    use urf::stationd::testing::heard::{entry, list_of};
    use urf::transport::Status;

    fn port(n: u16) -> port::Num {
        port::Num::new(n).unwrap()
    }

    fn quality(q: u8) -> routing::Quality {
        routing::Quality::new(q).unwrap()
    }

    /// A packetd that reports these tables and this status.
    fn knowing(tables: routing::Tables, status: Status) -> urf::packetd::Protocol {
        urf::packetd::Protocol::double(urf::packetd::Scripted {
            networks: Some(tables.into()),
            status: Some(status),
            ..urf::packetd::Scripted::default()
        })
    }

    fn dest(station: &str, aliases: &[&str], via: &str, q: u8, on: &str) -> routing::Destination {
        routing::Destination {
            station: id(station),
            aliases: aliases.iter().map(|a| Alias::parse(a).unwrap()).collect(),
            neighbor: id(via),
            quality: quality(q),
            word: routing::Word::Netrom { obsolescence: routing::Obsolescence::count(6).unwrap() },
            port: on.parse::<port::Name>().unwrap(),
        }
    }

    /// Two neighbors.  MELB is reachable through both, and LEMBBS and a
    /// bare callsign through one.
    fn tables() -> routing::Tables {
        routing::Tables {
            destinations: vec![
                dest("VK3XYZ", &["MELB", "MELCHT"], "VK2DOT-2", 192, "vhf0"),
                dest("VK3XYZ", &["MELB", "MELCHT"], "VK2ABC", 100, "vhf1"),
                dest("N7LEM-1", &["LEMBBS"], "VK2DOT-2", 200, "vhf0"),
                dest("VK4QQQ", &[], "VK2DOT-2", 150, "vhf0"),
            ],
            neighbors: vec![
                routing::Neighbor {
                    station: id("VK2ABC"),
                    port: "vhf1".parse::<urf::port::Name>().unwrap(),
                    quality: quality(100),
                    locked: false,
                },
                routing::Neighbor {
                    station: id("VK2DOT-2"),
                    port: "vhf0".parse::<urf::port::Name>().unwrap(),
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
            circuits: vec![
                CircuitStatus {
                    circuit: CircuitId(9),
                    protocol: Protocol::Netrom,
                    remote: Address::Station(id("VK3XYZ")),
                    local: Address::Station(id("N7LEM")),
                    user: Some(id("KZ2X-8")),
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
                    port: Some("vhf0".parse::<urf::port::Name>().unwrap()),
                    opened,
                    inbound: true,
                },
            ],
            ..Status::default()
        }
    }

    fn stack(config: urf_config::Config, packet: Arc<urf::packetd::Protocol>) -> CommandStack {
        let handles = StationHandles {
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_800_000_312, 0)),
            timezone: jiff::tz::TimeZone::get("US/Eastern").unwrap(),
            packet,
            config: Arc::new(config),
            mheard: crate::test_util::spawn_station().0.mheard.clone(),
        };
        let parser =
            DefinitionsParser::<StationCommands>::new(Binding::compiled_in(DEFINITIONS), handles);
        CommandStack::new(vec![Box::new(parser)])
    }

    async fn ask(packet: Arc<urf::packetd::Protocol>, line: &str) -> Vec<Response> {
        stack(urf_config::testing::config(), packet).dispatch(line, &mut test_state()).await
    }

    async fn ask_every_network(networks: Networks, line: &str) -> Vec<Response> {
        ask_of(config_with_every_network(), networks, line).await
    }

    async fn ask_of(config: urf_config::Config, networks: Networks, line: &str) -> Vec<Response> {
        let packet =
            urf::packetd::testing::Double { networks: Some(networks), ..Default::default() };
        stack(config, Arc::new(packet.protocol())).dispatch(line, &mut test_state()).await
    }

    fn said(text: &str) -> Vec<Response> {
        vec![Response::Output(text.into())]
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
    fn ports_lists_each_port_by_number_and_name() {
        let port = |num: u16, name: &str| {
            (
                port::Num::new(num).unwrap(),
                urf::transport::Port {
                    num: port::Num::new(num).unwrap(),
                    name: name.parse::<urf::port::Name>().unwrap(),
                },
            )
        };
        let ports =
            std::collections::BTreeMap::from([port(1, "vhf0"), port(2, "vhf1"), port(3, "udp0")]);
        assert_eq!(ports_listing(&ports), "Ports:\n  1 vhf0\n  2 vhf1\n  3 udp0\n");
        assert_eq!(
            ports_listing(&std::collections::BTreeMap::new()),
            "No ports — packetd not attached\n"
        );
    }

    #[tokio::test]
    async fn ports_and_the_heard_lists_are_worth_their_text() {
        let unattached: Arc<urf::packetd::Protocol> = Arc::new(urf::packetd::Protocol::none());
        assert_eq!(
            ask(unattached.clone(), "ports").await,
            said("No ports — packetd not attached\n")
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
             9 VK3XYZ N7LEM NET/ROM U=KZ2X-8 OUT 00:04:42\n"
        );
        assert_eq!(commands::cmd_links(&Status::default(), now).format(), "Links:\n  (none)\n");
    }

    #[tokio::test]
    async fn mheard_takes_a_port_by_number_as_linbpq_does() {
        let mheard = list_of(vec![entry("N7LEM", "vhf0"), entry("W1AW", "udp0")]);
        let mut context = StationHandles {
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_312, 0)),
            timezone: jiff::tz::TimeZone::UTC,
            packet: Arc::new(urf::packetd::testing::Double::offering().protocol()),
            config: Arc::new(urf_config::testing::config()),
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
        let mheard = list_of(vec![entry("N7LEM", "vhf0")]);
        let mut context = StationHandles {
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_312, 0)),
            timezone: jiff::tz::TimeZone::get("US/Eastern").unwrap(),
            packet: Arc::new(urf::packetd::Protocol::none()),
            config: Arc::new(urf_config::testing::config()),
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
    async fn every_heard_list_command_says_so_while_stationd_does_not_answer() {
        let nowhere = urf::dial::Address::Unix("/nonexistent/stationd.sock".into());
        let mut context = StationHandles {
            clock: urf::time::Clock::fixed(jiff::Timestamp::constant(1_700_000_312, 0)),
            timezone: jiff::tz::TimeZone::UTC,
            packet: Arc::new(urf::packetd::testing::Double::offering().protocol()),
            config: Arc::new(urf_config::testing::config()),
            mheard: List::at(&nowhere),
        };
        let mut state = test_state();
        for command in [
            StationCommands::Heard { port: None },
            StationCommands::Heard { port: Some(port(1)) },
            StationCommands::HeardSince { clock: Clock::Local, verbose: true, port: None },
        ] {
            assert_eq!(
                command.run(&mut context, &mut state).await,
                Ok(Evaluated::text("The heard list is not available.\n"))
            );
        }
    }

    #[tokio::test]
    async fn the_engine_is_read_for_nodes_routes_and_links() {
        let knowing: Arc<urf::packetd::Protocol> = Arc::new(knowing(tables(), circuits_up()));
        assert_eq!(
            ask(knowing.clone(), "NODES").await,
            said("Nodes:\nLEMBBS:N7LEM-1   MELB:VK3XYZ      MELCHT:VK3XYZ    VK4QQQ\n")
        );
        let expected = "Routes to MELB:VK3XYZ\n> 192 6 vhf0 VK2DOT-2\n  100 6 vhf1 VK2ABC\n";
        assert_eq!(ask(knowing.clone(), "n melb").await, said(expected));
        assert_eq!(ask(knowing.clone(), "NODES vk3xyz").await, said(expected));
        let expected = expected.replace("MELB:", "MELCHT:");
        assert_eq!(ask(knowing.clone(), "nodes melcht").await, said(&expected));
        assert_eq!(ask(knowing.clone(), "NODES VK9NON").await, said("Not found\n"));
        assert_eq!(
            ask(knowing.clone(), "ROUTES").await,
            said("Routes:\nvhf0 VK2DOT-2 192 3!\nvhf1 VK2ABC 100 1\n")
        );
        assert_eq!(
            ask(knowing.clone(), "links").await,
            said(concat!(
                "Links:\n7 VK2DOT-2 N7LEM AX.25 P=vhf0 IN 00:05:12\n",
                "9 VK3XYZ N7LEM NET/ROM U=KZ2X-8 OUT 00:04:42\n"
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
            ..dest("VK3XYZ", &["MELB", "MELCHT"], "VK2DOT-2", 250, "vhf1")
        });
        assert_eq!(
            ask(Arc::new(knowing(tables, Status::default())), "NODES MELB").await,
            said(
                "Routes to MELB:VK3XYZ\n> 250 - vhf1 VK2DOT-2 INP3 hops 2 rtt 1230 ms\n  192 6 vhf0 VK2DOT-2\n  100 6 vhf1 VK2ABC\n"
            )
        );
    }

    #[tokio::test]
    async fn nodes_says_a_locked_route_is_locked() {
        let tables = routing::Tables {
            destinations: vec![routing::Destination {
                word: routing::Word::Netrom { obsolescence: routing::Obsolescence::Locked },
                ..dest("VK3XYZ", &["MELB"], "VK2DOT-2", 192, "vhf0")
            }],
            neighbors: vec![],
        };
        assert_eq!(
            ask(Arc::new(knowing(tables, Status::default())), "NODES MELB").await,
            said("Routes to MELB:VK3XYZ\n> 192 locked vhf0 VK2DOT-2\n")
        );
    }

    #[tokio::test]
    async fn an_engine_that_knows_nothing_says_so() {
        let empty: Arc<urf::packetd::Protocol> =
            Arc::new(knowing(routing::Tables::default(), Status::default()));
        assert_eq!(ask(empty.clone(), "NODES").await, said("Nodes:\n  (none)\n"));
        assert_eq!(ask(empty, "ROUTES").await, said("Routes:\n  (none)\n"));
    }

    #[tokio::test]
    async fn without_an_engine_the_tables_are_absent() {
        let unattached: Arc<urf::packetd::Protocol> = Arc::new(urf::packetd::Protocol::none());
        assert_eq!(
            ask(unattached.clone(), "NODES").await,
            said("No nodes \u{2014} packetd not attached\n")
        );
        assert_eq!(
            ask(unattached.clone(), "ROUTES").await,
            said("No routes \u{2014} packetd not attached\n")
        );
        assert_eq!(
            ask(unattached, "LINKS").await,
            said("No links \u{2014} packetd not attached\n")
        );
    }

    #[tokio::test]
    async fn a_station_that_does_only_netrom_lists_its_tables_under_plain_headings() {
        let netrom_only = || {
            let mut config = config_with_every_network();
            config.rose = None;
            config.flexnet = None;
            config
        };
        assert_eq!(
            ask_of(netrom_only(), every_network(), "NODES").await,
            said("Nodes:\nBKWNDE:W1BKW-15\n")
        );
        assert_eq!(
            ask_of(netrom_only(), every_network(), "NODES BKWNDE").await,
            said("Routes to BKWNDE:W1BKW-15\n> 192 6 vhf N1XP-15\n")
        );
        assert_eq!(
            ask_of(netrom_only(), every_network(), "NODES DB0FHN").await,
            said("Not found\n")
        );
        assert_eq!(
            ask_of(netrom_only(), every_network(), "ROUTES").await,
            said("Routes:\nvhf N1XP-15 192 1\n")
        );
    }

    #[tokio::test]
    async fn nodes_has_a_section_for_each_network_the_station_does() {
        assert_eq!(
            ask_every_network(every_network(), "NODES").await,
            said(concat!(
                "NET/ROM nodes:\n",
                "BKWNDE:W1BKW-15\n",
                "FlexNet nodes:\n",
                "DB0FHN 0-15     12 DB0FHN\n",
                "DB0RGB 0-9      47 DB0FHN\n",
                "DB0XYZ 3-3      60 DB0ODW\n",
                "ROSE nodes:\n",
                "2080175526 F6BVP-10  f6bvp F6BVP-11\n",
                "2080175520 F6BVP-8   f6bvp F6BVP-11\n",
                "3020123456 VE7APU-9  vhf   VE7APU-9\n",
                "5050123456 VK2DOT-2  no route\n",
                "ROSE neighbors:\n",
                "f6bvp F6BVP-11  2 calls\n",
                "vhf   KB1TAE-9  1 call, not restarted\n",
                "vhf   VE7APU-9  0 calls, out of order\n",
            ))
        );
    }

    #[tokio::test]
    async fn routes_has_a_section_for_each_network_the_station_does() {
        assert_eq!(
            ask_every_network(every_network(), "ROUTES").await,
            said(concat!(
                "NET/ROM routes:\n",
                "vhf N1XP-15 192 1\n",
                "FlexNet routes:\n",
                "inet DB0FHN    up 12\n",
                "vhf  DB0ODW    down\n",
                "ROSE routes:\n",
                "2080        4 f6bvp F6BVP-11\n",
                "3020        4 vhf   VE7APU-9\n",
            ))
        );
    }

    #[tokio::test]
    async fn a_network_the_station_does_not_do_has_no_section() {
        let rose_only = || {
            let mut config = config_with_every_network();
            config.netrom = None;
            config.flexnet = None;
            config
        };
        assert_eq!(
            ask_of(rose_only(), Networks::default(), "NODES").await,
            said("ROSE nodes:\n  (none)\nROSE neighbors:\n  (none)\n")
        );
        assert_eq!(
            ask_of(rose_only(), Networks::default(), "ROUTES").await,
            said("ROSE routes:\n  (none)\n")
        );
    }

    #[tokio::test]
    async fn a_section_with_nothing_in_it_says_none() {
        assert_eq!(
            ask_every_network(Networks::default(), "NODES").await,
            said(concat!(
                "NET/ROM nodes:\n  (none)\n",
                "FlexNet nodes:\n  (none)\n",
                "ROSE nodes:\n  (none)\n",
                "ROSE neighbors:\n  (none)\n",
            ))
        );
    }

    #[tokio::test]
    async fn nodes_with_a_name_says_which_network_has_it() {
        assert_eq!(
            ask_every_network(every_network(), "NODES bkwnde").await,
            said("NET/ROM nodes:\nRoutes to BKWNDE:W1BKW-15\n> 192 6 vhf N1XP-15\n")
        );
        assert_eq!(
            ask_every_network(every_network(), "NODES db0rgb-3").await,
            said("FlexNet nodes:\nRoute to DB0RGB 0-9\n> 47 inet DB0FHN\n")
        );
        assert_eq!(
            ask_every_network(every_network(), "NODES f6bvp-11").await,
            said("ROSE neighbors:\nf6bvp F6BVP-11  2 calls\n")
        );
        assert_eq!(ask_every_network(every_network(), "NODES VK9NON").await, said("Not found\n"));
    }

    #[tokio::test]
    async fn nodes_finds_a_rose_node_by_either_of_its_addresses() {
        let f6bvp_10 = said("ROSE nodes:\n2080175526 F6BVP-10  f6bvp F6BVP-11\n");
        assert_eq!(ask_every_network(every_network(), "NODES f6bvp-10").await, f6bvp_10);
        assert_eq!(ask_every_network(every_network(), "NODES 2080175526").await, f6bvp_10);
        assert_eq!(ask_every_network(every_network(), "NODES 2080-175526").await, f6bvp_10);
        assert_eq!(
            ask_every_network(every_network(), "NODES VK2DOT-2").await,
            said("ROSE nodes:\n5050123456 VK2DOT-2  no route\n")
        );
        assert_eq!(
            ask_every_network(every_network(), "NODES 2080999999").await,
            said("Not found\n")
        );
    }

    #[tokio::test]
    async fn nodes_with_the_name_of_a_rose_node_that_is_a_neighbor_prints_both() {
        assert_eq!(
            ask_every_network(every_network(), "NODES VE7APU-9").await,
            said(concat!(
                "ROSE nodes:\n",
                "3020123456 VE7APU-9  vhf VE7APU-9\n",
                "ROSE neighbors:\n",
                "vhf VE7APU-9  0 calls, out of order\n",
            ))
        );
    }

    #[tokio::test]
    async fn nodes_with_a_name_that_two_networks_have_prints_both() {
        let mut networks = every_network();
        let fhn = networks.routes.flexnet[0].clone();
        networks.routes.flexnet.push(urf::flexnet::wire::Destination {
            addresses: urf::flexnet::Addresses {
                callsign: id("W1BKW").callsign(),
                ..fhn.addresses
            },
            ..fhn
        });
        assert_eq!(
            ask_every_network(networks, "NODES W1BKW-15").await,
            said(concat!(
                "NET/ROM nodes:\nRoutes to BKWNDE:W1BKW-15\n> 192 6 vhf N1XP-15\n",
                "FlexNet nodes:\nRoute to W1BKW 0-15\n> 12 inet DB0FHN\n",
            ))
        );
    }
}
