// SPDX-License-Identifier: ISC

use crate::command::eval::Commands;
use crate::command::eval::Evaluated;
use crate::definitions::Binding;
use crate::definitions::Diagnostic;
use crate::definitions::Invocation;
use crate::definitions::Value;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::definitions::parsed_once;
use crate::node::connect;
use crate::node::network_listings;
use crate::session::State;
use async_trait::async_trait;
use bstr::BString;
use std::sync::Arc;
use urf::packetd::Networks;
use urf::packetd::Protocol;
use urf::packetd::ProtocolError;
use urf::rose;
use urf::station;
use urf::transport::target::Target;
use urf_mail::octets;

pub(crate) const AX25: &str = include_str!("definitions/ax25.kdl");
pub(crate) const NETROM: &str = include_str!("definitions/netrom.kdl");
pub(crate) const ROSE: &str = include_str!("definitions/rose.kdl");
pub(crate) const FLEXNET: &str = include_str!("definitions/flexnet.kdl");

parsed_once! { pub(crate) fn ax25_definitions() -> Binding<Ax25Commands> = AX25; }
parsed_once! { pub(crate) fn netrom_definitions() -> Binding<NetromCommands> = NETROM; }
parsed_once! { pub(crate) fn rose_definitions() -> Binding<RoseCommands> = ROSE; }
parsed_once! { pub(crate) fn flexnet_definitions() -> Binding<FlexnetCommands> = FLEXNET; }

#[derive(Clone)]
pub(crate) struct NetworkHandles {
    pub packet: Arc<Protocol>,
    pub config: Arc<urf_config::Config>,
}

const AX25_SIGNATURES: &[Signature] = &[Signature {
    operation: "ac",
    params: &[Reads::optional("target", ValueType::Text)],
    quals: &[],
}];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ax25Commands {
    Call(Target),
}

impl Bound for Ax25Commands {
    const NAME: &'static str = "Ax25Commands";

    fn signatures() -> &'static [Signature] {
        AX25_SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "ac" => Ok(Self::Call(connect::ac(bound.text_opt("target")?.unwrap_or_default())?)),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for Ax25Commands {
    type Context = NetworkHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Call(target) => {
                Ok(connect::call(target, "AC", &context.packet, &context.config).await)
            }
        }
    }
}

pub(super) fn absent(what: &str, why: &ProtocolError) -> String {
    match why {
        ProtocolError::NotConfigured => {
            format!("No {what} \u{2014} packetd not attached\n")
        }
        reason => format!("No {what}: {reason}\n"),
    }
}

pub(super) async fn listed(
    packet: &Protocol,
    what: &str,
    print: impl FnOnce(&Networks) -> BString + Send,
) -> Evaluated {
    Evaluated::text(match packet.networks().await {
        Ok(networks) => print(&networks),
        Err(why) => absent(what, &why).into(),
    })
}

pub(super) fn route_to(route: Option<BString>) -> BString {
    route.unwrap_or_else(|| "Not found\n".into())
}

fn station_opt(bound: &Invocation<'_>, name: &str) -> Result<Option<station::Id>, Diagnostic> {
    Ok(match bound.param(name)? {
        Some(Value::Station(id)) => Some(*id),
        _ => None,
    })
}

const NETROM_SIGNATURES: &[Signature] = &[
    Signature {
        operation: "nc",
        params: &[Reads::required("node", ValueType::Station)],
        quals: &[],
    },
    Signature {
        operation: "nnodes",
        params: &[Reads::optional("node", ValueType::Word)],
        quals: &[],
    },
    Signature { operation: "nroutes", params: &[], quals: &[] },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NetromCommands {
    Connect { dst: station::Id },
    Nodes { node: Option<BString> },
    Routes,
}

impl Bound for NetromCommands {
    const NAME: &'static str = "NetromCommands";

    fn signatures() -> &'static [Signature] {
        NETROM_SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "nc" => Ok(Self::Connect { dst: bound.station("node")? }),
            "nnodes" => Ok(Self::Nodes { node: bound.word_opt("node")? }),
            "nroutes" => Ok(Self::Routes),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for NetromCommands {
    type Context = NetworkHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Connect { dst } => {
                Ok(connect::call(Target::Netrom { dst }, "NC", &context.packet, &context.config)
                    .await)
            }
            Self::Nodes { node: None } => {
                Ok(listed(&context.packet, "nodes", network_listings::netrom_nodes).await)
            }
            Self::Nodes { node: Some(name) } => {
                let route =
                    |networks: &Networks| route_to(network_listings::netrom_route(networks, &name));
                Ok(listed(&context.packet, "nodes", route).await)
            }
            Self::Routes => {
                Ok(listed(&context.packet, "routes", network_listings::netrom_routes).await)
            }
        }
    }
}

const ROSE_SIGNATURES: &[Signature] = &[
    Signature {
        operation: "rc",
        params: &[
            Reads::required("node", ValueType::Word),
            Reads::optional("station", ValueType::Station),
        ],
        quals: &[],
    },
    Signature { operation: "rroutes", params: &[], quals: &[] },
    Signature { operation: "rnodes", params: &[], quals: &[] },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RoseCommands {
    Call { node: CalledNode, called: Option<station::Id> },
    Routes,
    Nodes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CalledNode {
    At(rose::Address),
    Named(station::Id),
}

impl CalledNode {
    fn parse(typed: &[u8]) -> Result<Self, Diagnostic> {
        let at = octets::parse::<rose::Address>(typed).map(Self::At);
        at.or_else(|| octets::parse::<station::Id>(typed).map(Self::Named))
            .ok_or_else(|| no_such_node(typed))
    }

    async fn target(
        self,
        called: Option<station::Id>,
        packet: &Protocol,
    ) -> Result<Target, Diagnostic> {
        let name = match self {
            Self::At(dst) => return Ok(Target::Rose { dst, called }),
            Self::Named(name) => name,
        };
        let networks = packet.networks().await.map_err(|why| rc_refused(why.to_string()))?;
        let node = networks.routes.rose_nodes.iter().find(|node| node.ax25 == name);
        let node = node.ok_or_else(|| no_such_node(name.to_string().as_bytes()))?;
        Ok(Target::Rose { dst: node.address, called: called.or(Some(name)) })
    }
}

fn rc_refused(what: impl Into<BString>) -> Diagnostic {
    Diagnostic::Malformed { verb: "RC".to_owned(), what: what.into() }
}

fn no_such_node(typed: &[u8]) -> Diagnostic {
    let why = " is neither a ROSE address (10 digits) nor a ROSE node this station names";
    rc_refused(octets::between("", typed, why))
}

impl Bound for RoseCommands {
    const NAME: &'static str = "RoseCommands";

    fn signatures() -> &'static [Signature] {
        ROSE_SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "rc" => Ok(Self::Call {
                node: CalledNode::parse(&bound.word("node")?)?,
                called: station_opt(bound, "station")?,
            }),
            "rroutes" => Ok(Self::Routes),
            "rnodes" => Ok(Self::Nodes),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for RoseCommands {
    type Context = NetworkHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Call { node, called } => {
                let target = node.target(called, &context.packet).await?;
                Ok(connect::call(target, "RC", &context.packet, &context.config).await)
            }
            Self::Routes => {
                Ok(listed(&context.packet, "routes", network_listings::rose_routes).await)
            }
            Self::Nodes => Ok(listed(&context.packet, "nodes", network_listings::rose_nodes).await),
        }
    }
}

const FLEXNET_SIGNATURES: &[Signature] = &[
    Signature {
        operation: "fc",
        params: &[Reads::required("address", ValueType::Station)],
        quals: &[],
    },
    Signature {
        operation: "fnodes",
        params: &[Reads::optional("address", ValueType::Station)],
        quals: &[],
    },
    Signature { operation: "froutes", params: &[], quals: &[] },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FlexnetCommands {
    Connect { dst: station::Id },
    Nodes { address: Option<station::Id> },
    Routes,
}

impl Bound for FlexnetCommands {
    const NAME: &'static str = "FlexnetCommands";

    fn signatures() -> &'static [Signature] {
        FLEXNET_SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "fc" => Ok(Self::Connect { dst: bound.station("address")? }),
            "fnodes" => Ok(Self::Nodes { address: station_opt(bound, "address")? }),
            "froutes" => Ok(Self::Routes),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

#[async_trait]
impl Commands for FlexnetCommands {
    type Context = NetworkHandles;

    async fn run(
        self,
        context: &mut Self::Context,
        _state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        match self {
            Self::Connect { dst } => {
                Ok(connect::call(Target::Flexnet { dst }, "FC", &context.packet, &context.config)
                    .await)
            }
            Self::Nodes { address: None } => {
                Ok(listed(&context.packet, "nodes", network_listings::flexnet_nodes).await)
            }
            Self::Nodes { address: Some(address) } => {
                let route = |networks: &Networks| {
                    route_to(network_listings::flexnet_route(networks, address))
                };
                Ok(listed(&context.packet, "nodes", route).await)
            }
            Self::Routes => {
                let Some(node) = &context.config.flexnet else {
                    return Ok(Evaluated::text("*** FROUTES: this station does not do FlexNet\n"));
                };
                let neighbors =
                    |networks: &Networks| network_listings::flexnet_routes(networks, node);
                Ok(listed(&context.packet, "routes", neighbors).await)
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
    use crate::session::mode::Next;
    use crate::test_util::{
        config_with_every_network, every_network, flexnet_destinations, test_state,
    };
    use urf::netrom::Alias;
    use urf::netrom::routing;
    use urf::packetd::Networks;
    use urf::station::testing::id;
    use urf::station::wire::Routes;
    use urf::transport::Called;

    async fn ask(line: &str) -> Vec<Response> {
        ask_of(urf::packetd::testing::Double::offering().protocol(), line).await
    }

    async fn ask_of(packet: urf::packetd::Protocol, line: &str) -> Vec<Response> {
        let handles = NetworkHandles {
            packet: Arc::new(packet),
            config: Arc::new(config_with_every_network()),
        };
        let mut stack = CommandStack::new(vec![
            Box::new(DefinitionsParser::<Ax25Commands>::new(
                ax25_definitions().clone(),
                handles.clone(),
            )),
            Box::new(DefinitionsParser::<NetromCommands>::new(
                netrom_definitions().clone(),
                handles.clone(),
            )),
            Box::new(DefinitionsParser::<RoseCommands>::new(
                rose_definitions().clone(),
                handles.clone(),
            )),
            Box::new(DefinitionsParser::<FlexnetCommands>::new(
                flexnet_definitions().clone(),
                handles,
            )),
        ]);
        stack.dispatch(line, &mut test_state()).await
    }

    fn said(text: &str) -> Vec<Response> {
        vec![Response::Output(text.into())]
    }

    fn calls(text: &str, called: Called) -> Vec<Response> {
        vec![Response::Output(text.into()), Response::Transition(Next::Call(called))]
    }

    #[test]
    fn the_ax25_definitions_are_held_to_their_command_set() {
        let defs = Definitions::parse(AX25).unwrap();
        assert_eq!(defs.binds(), Some("Ax25Commands"));
        assert_eq!(defs.aligned_with(Ax25Commands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["AC"]);
    }

    #[test]
    fn the_netrom_definitions_are_held_to_their_command_set() {
        let defs = Definitions::parse(NETROM).unwrap();
        assert_eq!(defs.binds(), Some("NetromCommands"));
        assert_eq!(defs.aligned_with(NetromCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["NC", "NNODES", "NROUTES"]);
        assert_eq!(defs.command("nn").unwrap().usage(), "NN[ODES] [node]");
        assert_eq!(defs.command("nr").unwrap().usage(), "NR[OUTES]");
    }

    #[test]
    fn the_rose_definitions_are_held_to_their_command_set() {
        let defs = Definitions::parse(ROSE).unwrap();
        assert_eq!(defs.binds(), Some("RoseCommands"));
        assert_eq!(defs.aligned_with(RoseCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["RC", "RROUTES", "RNODES"]);
        assert_eq!(defs.command("rc").unwrap().usage(), "RC node [station]");
        assert_eq!(defs.command("rr").unwrap().usage(), "RR[OUTES]");
        assert_eq!(defs.command("rn").unwrap().usage(), "RN[ODES]");
    }

    #[tokio::test]
    async fn ac_places_the_ax25_call_it_is_given() {
        assert_eq!(
            ask("AC 2 W1AW VIA RELAY").await,
            calls(
                "Connecting to W1AW on port vhf1 via RELAY...\n",
                Called::Ax25 {
                    port: Some("vhf1".parse().unwrap()),
                    dst: id("W1AW"),
                    via: vec![id("RELAY")],
                }
            )
        );
    }

    #[tokio::test]
    async fn ac_calls_on_the_port_named_in_either_case() {
        let brock = calls(
            "Connecting to BROCK on port vhf1...\n",
            Called::Ax25 { port: Some("vhf1".parse().unwrap()), dst: id("BROCK"), via: Vec::new() },
        );
        assert_eq!(ask("ac vhf1 brock").await, brock);
        assert_eq!(ask("AC VHF1 BROCK").await, brock);
    }

    #[tokio::test]
    async fn ac_with_no_port_leaves_the_route_to_packetd() {
        assert_eq!(
            ask("ac w1aw").await,
            calls(
                "Connecting to W1AW...\n",
                Called::Ax25 { port: None, dst: id("W1AW"), via: Vec::new() }
            )
        );
    }

    #[tokio::test]
    async fn ac_refuses_what_it_cannot_call() {
        assert_eq!(ask("AC").await, said("*** Usage: AC [port] address [VIA digi,...]\n"));
        assert_eq!(ask("AC 9 W1AW").await, said("*** AC: there is no port 9\n"));
        assert_eq!(ask("AC nope W1AW").await, said("*** AC: there is no port nope\n"));
        assert_eq!(ask("AC 70000 W1AW").await, said("*** AC: 70000 is not a port (1-65535)\n"));
    }

    #[tokio::test]
    async fn nc_opens_a_netrom_circuit_to_an_alias_or_an_address() {
        assert_eq!(
            ask("NC kznode").await,
            calls("Connecting to KZNODE...\n", Called::Netrom { dst: id("KZNODE") })
        );
        assert_eq!(
            ask("NC W1BKW-15").await,
            calls("Connecting to W1BKW-15...\n", Called::Netrom { dst: id("W1BKW-15") })
        );
    }

    #[tokio::test]
    async fn nc_to_an_address_that_this_station_answers_goes_over_the_loopback() {
        assert_eq!(
            ask("NC N7LEM").await,
            calls(
                "Connecting to N7LEM...\n",
                Called::Ax25 { port: None, dst: id("N7LEM"), via: Vec::new() }
            )
        );
    }

    #[tokio::test]
    async fn nc_takes_a_node_and_no_port() {
        assert_eq!(ask("NC").await, said("*** Usage: NC node\n"));
        assert_eq!(ask("NC 2 W1AW").await, said("*** Usage: NC node\n"));
        assert_eq!(ask("NC V!").await, said("*** NC: node takes a station ID, not \"V!\"\n"));
    }

    fn knowing_melb() -> urf::packetd::Protocol {
        let tables = routing::Tables {
            destinations: vec![routing::Destination {
                station: id("VK3XYZ"),
                aliases: vec![Alias::parse("MELB").unwrap()],
                neighbor: id("VK2DOT-2"),
                quality: routing::Quality::new(192).unwrap(),
                word: routing::Word::Netrom {
                    obsolescence: routing::Obsolescence::count(6).unwrap(),
                },
                port: "vhf0".parse().unwrap(),
            }],
            neighbors: vec![routing::Neighbor {
                station: id("VK2DOT-2"),
                port: "vhf0".parse().unwrap(),
                quality: routing::Quality::new(192).unwrap(),
                locked: true,
            }],
        };
        urf::packetd::testing::Double::routing(tables).protocol()
    }

    #[tokio::test]
    async fn nnodes_lists_netroms_destinations_or_the_routes_to_one() {
        assert_eq!(ask_of(knowing_melb(), "NNODES").await, said("Nodes:\nMELB:VK3XYZ\n"));
        assert_eq!(
            ask_of(knowing_melb(), "nn melb").await,
            said("Routes to MELB:VK3XYZ\n> 192 6 vhf0 VK2DOT-2\n")
        );
        assert_eq!(ask_of(knowing_melb(), "NNODES VK9NON").await, said("Not found\n"));
    }

    #[tokio::test]
    async fn nroutes_lists_netroms_neighbors() {
        assert_eq!(
            ask_of(knowing_melb(), "NROUTES").await,
            said("Routes:\nvhf0 VK2DOT-2 192 1!\n")
        );
    }

    #[tokio::test]
    async fn the_netrom_listings_say_that_packetd_is_not_attached() {
        assert_eq!(
            ask_of(urf::packetd::Protocol::none(), "NNODES").await,
            said("No nodes \u{2014} packetd not attached\n")
        );
        assert_eq!(
            ask_of(urf::packetd::Protocol::none(), "NROUTES").await,
            said("No routes \u{2014} packetd not attached\n")
        );
    }

    #[test]
    fn the_flexnet_definitions_are_held_to_their_command_set() {
        let defs = Definitions::parse(FLEXNET).unwrap();
        assert_eq!(defs.binds(), Some("FlexnetCommands"));
        assert_eq!(defs.aligned_with(FlexnetCommands::signatures()), Ok(()));
        let names: Vec<&str> = defs.commands().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["FC", "FNODES", "FROUTES"]);
        assert_eq!(defs.command("fn").unwrap().usage(), "FN[ODES] [address]");
        assert_eq!(defs.command("fr").unwrap().usage(), "FR[OUTES]");
    }

    fn knowing_flexnet() -> urf::packetd::Protocol {
        let routes = Routes { flexnet: flexnet_destinations(), ..Routes::default() };
        knowing(Networks { routes, ..Networks::default() })
    }

    fn knowing(networks: Networks) -> urf::packetd::Protocol {
        urf::packetd::testing::Double { networks: Some(networks), ..Default::default() }.protocol()
    }

    #[tokio::test]
    async fn fnodes_lists_flexnets_destinations_with_their_cost_and_neighbor() {
        assert_eq!(
            ask_of(knowing(every_network()), "FNODES").await,
            said(concat!(
                "FlexNet nodes:\n",
                "DB0FHN 0-15     12 DB0FHN\n",
                "DB0RGB 0-9      47 DB0FHN\n",
                "DB0XYZ 3-3      60 DB0ODW\n",
            ))
        );
    }

    #[tokio::test]
    async fn fnodes_with_an_address_gives_the_route_to_the_range_that_holds_it() {
        assert_eq!(
            ask_of(knowing(every_network()), "FNODES DB0RGB-3").await,
            said("Route to DB0RGB 0-9\n> 47 inet DB0FHN\n")
        );
        assert_eq!(ask_of(knowing(every_network()), "FNODES DB0RGB-10").await, said("Not found\n"));
    }

    #[tokio::test]
    async fn fnodes_says_that_a_route_is_held_down() {
        assert_eq!(
            ask_of(knowing(every_network()), "FNODES DB0XYZ-3").await,
            said("Route to DB0XYZ 3-3\n> 60 vhf DB0ODW held down\n")
        );
    }

    #[tokio::test]
    async fn froutes_lists_the_configured_neighbors_with_their_link_and_its_cost() {
        assert_eq!(
            ask_of(knowing(every_network()), "FROUTES").await,
            said("FlexNet routes:\ninet DB0FHN    up 12\nvhf  DB0ODW    down\n")
        );
    }

    #[tokio::test]
    async fn rroutes_lists_each_prefix_its_digits_its_port_and_its_neighbor() {
        assert_eq!(
            ask_of(knowing(every_network()), "RROUTES").await,
            said(concat!(
                "ROSE routes:\n",
                "2080        4 f6bvp F6BVP-11\n",
                "3020        4 vhf   VE7APU-9\n",
            ))
        );
    }

    #[tokio::test]
    async fn rnodes_lists_the_named_nodes_with_their_routes_and_then_the_neighbors() {
        assert_eq!(
            ask_of(knowing(every_network()), "RNODES").await,
            said(concat!(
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
    async fn a_named_node_is_shown_with_the_longest_route_that_matches_its_address() {
        let route = |prefix: &str, digits, neighbor| rose::wire::Route {
            prefix: prefix.parse().unwrap(),
            digits: urf::packet::wire::Bounded::new(digits).unwrap(),
            neighbor: id(neighbor),
            port: "vhf".parse().unwrap(),
        };
        let node = |address: &str| rose::wire::NamedNode {
            ax25: id("F6BVP-10"),
            address: address.parse().unwrap(),
        };
        let networks = |address| Networks {
            routes: Routes {
                rose: vec![
                    route("0000000000", 0, "W1AW"),
                    route("2080175526", 4, "K2ABC-7"),
                    route("2080170000", 6, "N7LEM"),
                    route("2080170000", 6, "KZ2X"),
                ],
                rose_nodes: vec![node(address)],
                ..Routes::default()
            },
            ..Networks::default()
        };
        let listed = |address, neighbor| {
            said(&format!(
                "ROSE nodes:\n{address} F6BVP-10  vhf {neighbor}\nROSE neighbors:\n  (none)\n"
            ))
        };
        let rnodes = |address| ask_of(knowing(networks(address)), "RNODES");
        assert_eq!(rnodes("2080175526").await, listed("2080175526", "N7LEM"));
        assert_eq!(rnodes("2080999999").await, listed("2080999999", "K2ABC-7"));
        assert_eq!(rnodes("5050123456").await, listed("5050123456", "W1AW"));
    }

    #[tokio::test]
    async fn a_network_that_knows_nothing_lists_none() {
        let nothing = || knowing(Networks::default());
        assert_eq!(ask_of(nothing(), "FNODES").await, said("FlexNet nodes:\n  (none)\n"));
        assert_eq!(ask_of(nothing(), "RROUTES").await, said("ROSE routes:\n  (none)\n"));
        assert_eq!(
            ask_of(nothing(), "RNODES").await,
            said("ROSE nodes:\n  (none)\nROSE neighbors:\n  (none)\n")
        );
    }

    #[tokio::test]
    async fn the_listings_of_flexnet_and_rose_say_that_packetd_is_not_attached() {
        let unattached = urf::packetd::Protocol::none;
        let nodes = said("No nodes \u{2014} packetd not attached\n");
        let routes = said("No routes \u{2014} packetd not attached\n");
        assert_eq!(ask_of(unattached(), "FNODES").await, nodes);
        assert_eq!(ask_of(unattached(), "FROUTES").await, routes);
        assert_eq!(ask_of(unattached(), "RNODES").await, nodes);
        assert_eq!(ask_of(unattached(), "RROUTES").await, routes);
    }

    #[tokio::test]
    async fn fc_calls_an_address_in_a_destinations_range_and_names_no_port() {
        assert_eq!(
            ask_of(knowing_flexnet(), "FC DB0RGB-9").await,
            calls(
                "Connecting to DB0RGB-9...\n",
                Called::Ax25 { port: None, dst: id("DB0RGB-9"), via: Vec::new() }
            )
        );
    }

    #[tokio::test]
    async fn fc_refuses_an_address_that_flexnet_has_no_route_to() {
        assert_eq!(
            ask_of(knowing_flexnet(), "FC DB0RGB-10").await,
            said("*** FC: FlexNet has no route to DB0RGB-10\n")
        );
        assert_eq!(
            ask_of(knowing_flexnet(), "FC W1AW").await,
            said("*** FC: FlexNet has no route to W1AW\n")
        );
    }

    #[tokio::test]
    async fn fc_says_that_there_is_no_packetd_to_ask() {
        assert_eq!(
            ask_of(urf::packetd::Protocol::none(), "FC DB0FHN").await,
            said("*** FC: no packetd configured\n")
        );
    }

    #[tokio::test]
    async fn fc_takes_one_address() {
        assert_eq!(ask("FC").await, said("*** Usage: FC address\n"));
        assert_eq!(ask("FC DB0FHN W1AW").await, said("*** Usage: FC address\n"));
        assert_eq!(
            ask("FC *DB0FHN").await,
            said("*** FC: address takes a station ID, not \"*DB0FHN\"\n")
        );
    }

    #[tokio::test]
    async fn rc_calls_an_x121_address_with_a_station_or_without() {
        let dst = "3100617401".parse::<rose::Address>().unwrap();
        assert_eq!(
            ask("RC 3100617401 KZ2X-1").await,
            calls(
                "Connecting to KZ2X-1 at 3100617401...\n",
                Called::Rose { dst, called: Some(id("KZ2X-1")) }
            )
        );
        assert_eq!(
            ask("RC 3100-617401").await,
            calls("Connecting to 3100617401...\n", Called::Rose { dst, called: None })
        );
    }

    #[tokio::test]
    async fn rc_calls_a_named_node_at_its_address() {
        let dst = "2080175526".parse::<rose::Address>().unwrap();
        assert_eq!(
            ask_of(knowing(every_network()), "RC f6bvp-10").await,
            calls(
                "Connecting to F6BVP-10 at 2080175526...\n",
                Called::Rose { dst, called: Some(id("F6BVP-10")) }
            )
        );
        assert_eq!(
            ask_of(knowing(every_network()), "RC F6BVP-10 F6BVP-8").await,
            calls(
                "Connecting to F6BVP-8 at 2080175526...\n",
                Called::Rose { dst, called: Some(id("F6BVP-8")) }
            )
        );
    }

    #[tokio::test]
    async fn rc_refuses_what_is_neither_an_x121_address_nor_a_named_node() {
        let refused = |typed| {
            said(&format!(
                "*** RC: {typed} is neither a ROSE address (10 digits) nor a ROSE node this station names\n"
            ))
        };
        let rc = |line| ask_of(knowing(every_network()), line);
        assert_eq!(rc("RC W1AW").await, refused("W1AW"));
        assert_eq!(rc("RC F6BVP-11 F6BVP-8").await, refused("F6BVP-11"));
        assert_eq!(rc("RC 20801755261").await, refused("20801755261"));
        assert_eq!(rc("RC V!").await, refused("V!"));
    }

    #[tokio::test]
    async fn rc_to_a_name_says_that_there_is_no_packetd_to_ask() {
        let unattached = || urf::packetd::Protocol::none();
        assert_eq!(
            ask_of(unattached(), "RC F6BVP-10").await,
            said("*** RC: no packetd configured\n")
        );
    }

    #[tokio::test]
    async fn rc_takes_a_node_and_a_station() {
        assert_eq!(ask("RC").await, said("*** Usage: RC node [station]\n"));
        assert_eq!(ask("RC 3100617401 KZ2X-1 W1AW").await, said("*** Usage: RC node [station]\n"));
    }
}

#[cfg(test)]
mod properties;
