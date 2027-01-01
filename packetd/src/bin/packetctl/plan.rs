// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::fmt::Write;

use urf::netrom::routing::Destination;
use urf::packet::identity::Identity;
use urf::packet::link::Port;
use urf::rose::Prefix;
use urf::station::Id;
use urf::station::wire::{
    Configuration, Identity as Station, Loopback, Neighbor, NeighborStatus, PortIdentity, Routes,
    Step,
};
use urf::{ax25, flexnet, netrom, rose};

fn listed<'a>(ids: impl IntoIterator<Item = &'a Id>) -> String {
    ids.into_iter().map(|id| format!(" {id}")).collect()
}

fn port(port: &PortIdentity) -> String {
    let mut out = format!("port {}", port.port);
    if let Some(address) = port.address {
        let _ = write!(out, " address {address}");
    }
    if !port.digipeat.is_empty() {
        let _ = write!(out, " digipeat{}", listed(&port.digipeat));
    }
    out
}

fn rose_node(node: &rose::wire::Node) -> String {
    let addresses = std::iter::once(&node.address).chain(&node.coverage);
    let at: String = addresses.map(|address| format!(" {}", address.hyphenated())).collect();
    format!("rose node {} at{at}", node.ax25)
}

fn prefix_block((prefix, options): (&Prefix, &BTreeSet<rose::wire::Workaround>)) -> String {
    let options: Vec<String> = options.iter().map(ToString::to_string).collect();
    let options = options.join("; ");
    if prefix.digits() == 0 {
        format!("prefix \"0\" mask=0 {{ options {{ {options} }} }}")
    } else {
        format!("prefix \"{prefix}\" {{ options {{ {options} }} }}")
    }
}

fn rose(node: &rose::wire::Node) -> impl Iterator<Item = String> {
    std::iter::once(rose_node(node)).chain(node.far_ends.iter().map(prefix_block))
}

fn flexnet_node(node: &flexnet::wire::Node) -> Vec<String> {
    let mut out = vec![format!("flexnet node {}", node.addresses)];
    out.extend(node.neighbors.iter().map(|(address, neighbor)| {
        let passive = if neighbor.passive { " passive" } else { "" };
        let relaxed = if neighbor.relaxed { " relaxed" } else { "" };
        format!("flexnet neighbor {address} port {}{passive}{relaxed}", neighbor.port)
    }));
    out
}

fn netrom_node(node: &netrom::wire::Node) -> String {
    let mut out = format!("netrom node {}", node.id);
    if let Some(alias) = node.alias {
        let _ = write!(out, " alias {alias}");
    }
    if !node.addresses.is_empty() {
        let _ = write!(out, " addresses{}", listed(&node.addresses));
    }
    out
}

fn station(station: &Station) -> Vec<String> {
    let netrom = station.netrom.as_ref().map(netrom_node);
    let rose = station.rose.iter().flat_map(rose);
    let arngll = station.arngll.map(|address| format!("arngll {address}"));
    let flexnet = station.flexnet.iter().flat_map(flexnet_node);
    let ports = station.ports.iter().map(port);
    netrom.into_iter().chain(rose).chain(flexnet).chain(arngll).chain(ports).collect()
}

fn neighbor(neighbor: &Neighbor) -> String {
    let mut out = format!("neighbor {} port {}", neighbor.address, neighbor.port);
    if !neighbor.via.is_empty() {
        let _ = write!(out, " via{}", listed(neighbor.via.iter()));
    }
    if let Some(mode) = neighbor.mode {
        let _ = write!(out, " mode {mode}");
    }
    if let Some(netrom) = neighbor.netrom {
        out.push_str(&netrom_settings(netrom));
    }
    if let Some(max_calls) = neighbor.max_calls {
        let _ = write!(out, " max_calls {}", max_calls.get());
    }
    out.push_str(&options(&neighbor.options.names()));
    out
}

fn options(names: &[String]) -> String {
    if names.is_empty() { String::new() } else { format!(" options {}", names.join(" ")) }
}

fn netrom_settings(netrom: netrom::wire::NeighborSettings) -> String {
    let mut out = String::from(" netrom");
    if let Some(quality) = netrom.quality {
        let _ = write!(out, " quality {}", quality.get());
    }
    if let Some(inp3) = netrom.inp3 {
        out.push_str(" inp3");
        if let Some(limit) = inp3.negative_limit.unless_default() {
            let _ = write!(out, " negative_limit {limit}");
        }
    }
    out
}

fn observed(status: &NeighborStatus) -> String {
    let mut out = neighbor(&status.neighbor);
    out.push_str(if status.configured { " configured" } else { " learned" });
    if let Some(quality) = status.quality {
        let _ = write!(out, " route quality {quality}");
    }
    let _ = write!(out, " sent {} received {}", status.frames_sent, status.frames_received);
    if let Some(at) = status.last_heard {
        let _ = write!(out, " heard {at}");
    }
    if let Some(mode) = status.heard_in {
        let _ = write!(out, " in {mode}");
    }
    if let Some(opening) = status.opening {
        let _ = write!(out, " opens {opening}");
    }
    out
}

fn rose_route(route: &rose::wire::Route) -> String {
    let shown = usize::try_from(route.digits.get()).unwrap_or(0).max(1);
    let prefix: String = route.prefix.digits().chars().take(shown).collect();
    format!(
        "rose route {prefix} mask {} via {} port {}",
        route.digits.get(),
        route.neighbor,
        route.port,
    )
}

fn rose_named_node(node: &rose::wire::NamedNode) -> String {
    format!("rose named node {} at {}", node.ax25, node.address.hyphenated())
}

fn destination(node: &Destination) -> String {
    let aliases: String = node.aliases.iter().map(|alias| format!(" {alias}")).collect();
    format!(
        "netrom destination {}{aliases} via {} port {} quality {}",
        node.station,
        node.neighbor,
        node.port,
        node.quality.get()
    )
}

fn flexnet_destination(destination: &flexnet::wire::Destination) -> String {
    format!(
        "flexnet destination {} via {} port {} cost {}{}",
        destination.addresses,
        destination.neighbor,
        destination.port,
        destination.cost,
        if destination.held_down { " held-down" } else { "" },
    )
}

fn ax25_name(role: &ax25::wire::Role) -> String {
    match role {
        ax25::wire::Role::Station { station, .. } => station.to_string(),
        ax25::wire::Role::Digipeater(id) => format!("{id} digipeater"),
        ax25::wire::Role::CallsOnly(id) => id.to_string(),
    }
}

fn loopback(name: &Loopback) -> String {
    match name {
        Loopback::Ax25(name) => {
            let ports: String = name.ports.iter().map(|port| format!(" port {port}")).collect();
            format!("loopback ax25 {}{ports}", ax25_name(&name.role))
        }
        Loopback::Netrom(name) => netrom_loopback(name),
        Loopback::Rose(at) => rose_loopback(at),
    }
}

fn netrom_loopback(name: &netrom::wire::Name) -> String {
    match name.station() {
        Some(station) => format!("loopback netrom {station}"),
        None => "loopback netrom".to_owned(),
    }
}

fn rose_loopback(name: &rose::wire::Name) -> String {
    let at = name.address().hyphenated();
    match name.ax25() {
        Some(ax25) => format!("loopback rose {ax25} at {at}"),
        None => format!("loopback rose at {at}"),
    }
}

fn lines(lines: impl IntoIterator<Item = String>) -> String {
    lines.into_iter().map(|line| line + "\n").collect()
}

pub(crate) fn describe(identity: &Identity) -> String {
    let neighbors = identity.neighbors.iter().map(neighbor);
    let routes = identity.routes.iter().map(rose_route);
    let rose_nodes = identity.rose_nodes.iter().map(rose_named_node);
    lines(station(&identity.station).into_iter().chain(neighbors).chain(routes).chain(rose_nodes))
}

pub(crate) fn configured(configuration: &Configuration) -> String {
    let generation = format!("generation {}", configuration.generation);
    lines(std::iter::once(generation).chain(station(&configuration.identity)))
}

pub(crate) fn neighbors(table: &[NeighborStatus]) -> String {
    lines(table.iter().map(observed))
}

pub(crate) fn routes(routes: &Routes) -> String {
    let nodes = routes.destinations.iter().map(destination);
    let rose = routes.rose.iter().map(rose_route);
    let rose_nodes = routes.rose_nodes.iter().map(rose_named_node);
    let flexnet = routes.flexnet.iter().map(flexnet_destination);
    let loopback = routes.loopback.iter().map(loopback);
    lines(nodes.chain(rose).chain(rose_nodes).chain(flexnet).chain(loopback))
}

fn measured(port: &Port) -> String {
    let paclen = format!("paclen {}", port.paclen);
    let size = port.effective_packet_size.map(|size| format!("streams cut at {size}"));
    let loss = port
        .loss
        .map(|loss| format!("{:.2} frames lost per 1000 octets", loss.per_octet() * 1000.0));
    let occupancy = port
        .occupancy
        .map(|occupancy| format!("channel busy {:.0}%", occupancy.fraction() * 100.0));
    let figures: Vec<String> =
        [Some(paclen), size, loss, occupancy].into_iter().flatten().collect();
    format!("{}: {}", port.name, figures.join(", "))
}

pub(crate) fn ports(ports: &[Port]) -> String {
    lines(ports.iter().map(measured))
}

#[derive(Clone, Copy)]
pub enum Clients {
    Served(Step),
    NoSocket,
}

pub fn brought_up(clients: Clients, ports: Step) -> String {
    let already = |step| match step {
        Step::Taken => "",
        Step::TakenBefore => "already ",
    };
    let clients = match clients {
        Clients::Served(step) => format!("clients {}served", already(step)),
        Clients::NoSocket => {
            "clients not served: packetd's configuration has no clients stanza".to_owned()
        }
    };
    format!("{clients}\nports {}started\n", already(ports))
}
