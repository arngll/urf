// SPDX-License-Identifier: ISC

use crate::command::format::ResponseFormat;
use crate::command::format::section;
use crate::commands;
use bstr::BString;
use bstr::ByteVec;
use std::cmp::Reverse;
use urf::flexnet::wire::Destination;
use urf::flexnet::wire::Node;
use urf::packetd::Networks;
use urf::port;
use urf::rose::Address;
use urf::rose::wire::NamedNode;
use urf::rose::wire::NeighborState;
use urf::rose::wire::Route;
use urf::station;
use urf::station::wire::NeighborStatus;
use urf_config::Config;
use urf_mail::octets;

const NETROM_NODES: &str = "NET/ROM nodes:";
const FLEXNET_NODES: &str = "FlexNet nodes:";
const ROSE_NODES: &str = "ROSE nodes:";
const ROSE_NEIGHBORS: &str = "ROSE neighbors:";

fn does_only_netrom(config: &Config) -> bool {
    config.flexnet.is_none() && config.rose.is_none()
}

pub(super) fn nodes(networks: &Networks, config: &Config) -> BString {
    if does_only_netrom(config) {
        return netrom_nodes(networks);
    }
    let mut out = BString::default();
    if config.netrom.is_some() {
        let rows = commands::cmd_nodes(&networks.netrom()).rows();
        out.push_str(section(NETROM_NODES, &rows));
    }
    if config.flexnet.is_some() {
        out.push_str(flexnet_nodes(networks));
    }
    if config.rose.is_some() {
        out.push_str(rose_nodes(networks));
    }
    out
}

pub(super) fn node(networks: &Networks, config: &Config, name: &[u8]) -> Option<BString> {
    if does_only_netrom(config) {
        return netrom_route(networks, name);
    }
    let address = octets::parse::<station::Id>(name);
    let netrom = config.netrom.as_ref().and_then(|_| netrom_route(networks, name));
    let flexnet =
        config.flexnet.as_ref().and(address).and_then(|address| flexnet_route(networks, address));
    let mut sections: Vec<BString> = [(NETROM_NODES, netrom), (FLEXNET_NODES, flexnet)]
        .into_iter()
        .filter_map(|(heading, found)| Some(octets::between(&format!("{heading}\n"), found?, "")))
        .collect();
    if config.rose.is_some() {
        sections.extend(rose_node(networks, name));
    }
    (!sections.is_empty()).then(|| bstr::concat(sections).into())
}

pub(super) fn routes(networks: &Networks, config: &Config) -> BString {
    if does_only_netrom(config) {
        return netrom_routes(networks);
    }
    let mut out = BString::default();
    if config.netrom.is_some() {
        let rows = commands::cmd_routes(&networks.netrom()).rows();
        out.push_str(section("NET/ROM routes:", &rows));
    }
    if let Some(node) = &config.flexnet {
        out.push_str(flexnet_routes(networks, node));
    }
    if config.rose.is_some() {
        out.push_str(rose_routes(networks));
    }
    out
}

fn width<'a>(ports: impl Iterator<Item = &'a port::Name>) -> usize {
    ports.map(|port| port.to_string().len()).max().unwrap_or_default()
}

pub(super) fn netrom_nodes(networks: &Networks) -> BString {
    commands::cmd_nodes(&networks.netrom()).format()
}

pub(super) fn netrom_route(networks: &Networks, name: &[u8]) -> Option<BString> {
    commands::cmd_node(&networks.netrom(), name).map(|routes| routes.format())
}

pub(super) fn netrom_routes(networks: &Networks) -> BString {
    commands::cmd_routes(&networks.netrom()).format()
}

pub(super) fn flexnet_nodes(networks: &Networks) -> BString {
    let row = |to: &Destination| {
        format!("{:<12} {:>5} {}", to.addresses.to_string(), to.cost, to.neighbor)
    };
    let rows: Vec<String> = networks.routes.flexnet.iter().map(row).collect();
    section(FLEXNET_NODES, &rows)
}

pub(super) fn flexnet_route(networks: &Networks, address: station::Id) -> Option<BString> {
    let route = |to: &Destination| {
        let held_down = if to.held_down { " held down" } else { "" };
        format!("Route to {}\n> {} {} {}{held_down}\n", to.addresses, to.cost, to.port, to.neighbor)
    };
    let to_address = |to: &&Destination| to.addresses.contains(address);
    let routes: String = networks.routes.flexnet.iter().filter(to_address).map(route).collect();
    (!routes.is_empty()).then(|| routes.into())
}

pub(super) fn flexnet_routes(networks: &Networks, node: &Node) -> BString {
    let width = width(node.neighbors.values().map(|neighbor| &neighbor.port));
    let local = node.addresses.lowest();
    let rows: Vec<String> = node
        .neighbors
        .iter()
        .map(|(address, neighbor)| {
            let up = networks.neighbor_links.iter().any(|link| {
                link.neighbor == *address
                    && link.port == neighbor.port
                    && link.local == local
                    && link.effective.is_some()
            });
            let state = if up { "up" } else { "down" };
            let cost = networks
                .routes
                .flexnet
                .iter()
                .find(|to| {
                    to.neighbor == *address
                        && to.port == neighbor.port
                        && to.addresses.contains(*address)
                })
                .map(|to| format!(" {}", to.cost))
                .unwrap_or_default();
            let port = neighbor.port.to_string();
            format!("{port:<width$} {:<9} {state}{cost}", address.to_string())
        })
        .collect();
    section("FlexNet routes:", &rows)
}

pub(super) fn rose_routes(networks: &Networks) -> BString {
    let routes = &networks.routes.rose;
    let width = width(routes.iter().map(|route| &route.port));
    let row = |route: &Route| {
        let digits = route.digits.get();
        let prefix = route.prefix.digits();
        let shown: String = prefix.chars().zip(0..digits.max(1)).map(|(digit, _)| digit).collect();
        format!("{shown:<10} {digits:>2} {:<width$} {}", route.port.to_string(), route.neighbor)
    };
    let rows: Vec<String> = routes.iter().map(row).collect();
    section("ROSE routes:", &rows)
}

fn rose_neighbor(status: &NeighborStatus, state: &NeighborState, width: usize) -> String {
    let calls = match state.calls {
        1 => "1 call".to_owned(),
        calls => format!("{calls} calls"),
    };
    let wrong = if state.out_of_order_for.is_some() {
        ", out of order"
    } else if !state.restarted {
        ", not restarted"
    } else {
        ""
    };
    let port = status.neighbor.port.to_string();
    format!("{port:<width$} {:<9} {calls}{wrong}", status.neighbor.address.to_string())
}

fn rose_neighbor_rows(networks: &Networks, wanted: impl Fn(station::Id) -> bool) -> Vec<String> {
    let neighbors: Vec<(&NeighborStatus, &NeighborState)> = networks
        .neighbors
        .iter()
        .filter_map(|status| Some((status, status.rose.as_ref()?)))
        .filter(|(status, _)| wanted(status.neighbor.address))
        .collect();
    let width = width(neighbors.iter().map(|(status, _)| &status.neighbor.port));
    neighbors.into_iter().map(|(status, state)| rose_neighbor(status, state, width)).collect()
}

fn rose_route_to(networks: &Networks, address: Address) -> Option<&Route> {
    let matches = |route: &&Route| {
        let digits = route.digits.get();
        route.prefix.prefix(digits) == address.prefix(digits)
    };
    networks.routes.rose.iter().filter(matches).min_by_key(|route| Reverse(route.digits.get()))
}

fn rose_node_rows(networks: &Networks, wanted: impl Fn(&NamedNode) -> bool) -> Vec<String> {
    let nodes: Vec<(&NamedNode, Option<&Route>)> = networks
        .routes
        .rose_nodes
        .iter()
        .filter(|node| wanted(node))
        .map(|node| (node, rose_route_to(networks, node.address)))
        .collect();
    let width = width(nodes.iter().filter_map(|(_, route)| Some(&(*route)?.port)));
    let row = |(node, route): (&NamedNode, Option<&Route>)| {
        let through = match route {
            Some(route) => format!("{:<width$} {}", route.port.to_string(), route.neighbor),
            None => "no route".to_owned(),
        };
        format!("{} {:<9} {through}", node.address, node.ax25.to_string())
    };
    nodes.into_iter().map(row).collect()
}

pub(super) fn rose_nodes(networks: &Networks) -> BString {
    let nodes = section(ROSE_NODES, &rose_node_rows(networks, |_| true));
    let neighbors = section(ROSE_NEIGHBORS, &rose_neighbor_rows(networks, |_| true));
    bstr::concat([nodes, neighbors]).into()
}

fn rose_node(networks: &Networks, name: &[u8]) -> Option<BString> {
    let x121 = octets::parse::<Address>(name);
    let ax25 = octets::parse::<station::Id>(name);
    let nodes =
        rose_node_rows(networks, |node| x121 == Some(node.address) || ax25 == Some(node.ax25));
    let neighbors = rose_neighbor_rows(networks, |neighbor| ax25 == Some(neighbor));
    let found: Vec<BString> = [(ROSE_NODES, nodes), (ROSE_NEIGHBORS, neighbors)]
        .into_iter()
        .filter(|(_, rows)| !rows.is_empty())
        .map(|(heading, rows)| section(heading, &rows))
        .collect();
    (!found.is_empty()).then(|| bstr::concat(found).into())
}
