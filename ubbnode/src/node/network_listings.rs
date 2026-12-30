// SPDX-License-Identifier: ISC

use crate::command::format::ResponseFormat;
use crate::commands;
use bstr::BString;
use urf::flexnet::wire::Destination;
use urf::flexnet::wire::Node;
use urf::packetd::Networks;
use urf::port;
use urf::rose::wire::NeighborState;
use urf::rose::wire::Route;
use urf::station;
use urf::station::wire::NeighborStatus;

fn section(heading: &str, rows: &[String]) -> BString {
    if rows.is_empty() {
        return format!("{heading}\n  (none)\n").into();
    }
    format!("{heading}\n{}\n", rows.join("\n")).into()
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
    section("FlexNet nodes:", &rows)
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

fn rose_neighbors(networks: &Networks) -> impl Iterator<Item = (&NeighborStatus, &NeighborState)> {
    networks.neighbors.iter().filter_map(|status| Some((status, status.rose.as_ref()?)))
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

pub(super) fn rose_nodes(networks: &Networks) -> BString {
    let width = width(rose_neighbors(networks).map(|(status, _)| &status.neighbor.port));
    let rows: Vec<String> = rose_neighbors(networks)
        .map(|(status, state)| rose_neighbor(status, state, width))
        .collect();
    section("ROSE nodes:", &rows)
}
