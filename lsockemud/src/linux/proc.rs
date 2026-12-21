// SPDX-License-Identifier: ISC

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt::Write;

use urf::types::netrom::Alias;
use urf::types::netrom::routing::{Destination, Word};
use urf::types::{port, station};
use urf::wire::rose::Route;
use urf::wire::station::{Neighbor, NeighborStatus};

use crate::config::User;
use crate::linux::ax25::{Iamdigi, Info};
use crate::linux::netrom::CircuitState;
use crate::linux::rose::{self, Sockaddr};

const NET: &[u8] = b"/proc/net/";
const SYS_NET: &[u8] = b"/proc/sys/net/";
const NR_DEFAULT_FAILS: u32 = 2;
const NR_DEFAULT_OBS: u32 = 6;

const NETROM_SOCKETS: &str = "user_addr dest_node src_node  dev    my  your  st  vs  vr  va    t1     t2     t4      idle   n2  wnd Snd-Q Rcv-Q inode\n";
const AX25_ROUTES: &str = "callsign  dev  mode digipeaters\n";
const NO_IP_MODE: &str = "    *";
const DEFAULT_POLICY: u8 = 0;
const UNREPORTED: u8 = 0;
const NO_INODE: u8 = 0;
const NO_DESTINATION: &str = "*";
const NODES: &str = "callsign  mnemonic w n qual obs neigh qual obs neigh qual obs neigh\n";
const NEIGHBORS: &str = "addr  callsign  dev  qual lock count failed digipeaters\n";
const ROUTES: usize = 3;
const IN_USE: usize = 1;
const NO_ALIAS: &str = "*";
const NO_DEVICE: &str = "???";
const NEVER_FAILED: u8 = 0;
const ROSE_SOCKETS: &str = "dest_addr  dest_call src_addr   src_call  dev   lci neigh st vs vr va   t  t1  t2  t3  hb    idle Snd-Q Rcv-Q inode\n";
const NULL_CALLSIGN: &str = "??????-?";
const LCI: u32 = 0x0fff;
const ROSE_NODES: &str = "address    mask n neigh neigh neigh\n";
const ROSE_NEIGHBORS: &str = "addr  callsign  dev  count use mode restart  t0  tf digipeaters\n";
pub(crate) const ROSE_ROUTES: &str =
    "lci  address     callsign   neigh  <-> lci  address     callsign   neigh\n";
const DTE: &str = "DTE";
const NOT_RESTARTED: &str = "no";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum File {
    Dev,
    Ax25(Ax25),
    Netrom(Netrom),
    Rose(Rose),
    Sysctl(Sysctl),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sysctl {
    NetromLinkFailsCount,
    NetromObsolescenceCountInitialiser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ax25 {
    Sockets,
    Routes,
    Calls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Netrom {
    Sockets,
    Nodes,
    Neighbors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rose {
    Sockets,
    Nodes,
    Neighbors,
    Routes,
}

trait Family: Copy + 'static {
    const FILES: &'static [Self];

    fn name(self) -> &'static str;

    fn read(name: &[u8]) -> Option<Self> {
        Self::FILES.iter().copied().find(|file| file.name().as_bytes() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ax25Socket<'a> {
    pub(crate) magic: u64,
    pub(crate) device: Option<&'a str>,
    pub(crate) source: station::Id,
    pub(crate) destination: Option<station::Id>,
    pub(crate) via: &'a [station::Id],
    pub(crate) repeated: usize,
    pub(crate) iamdigi: Iamdigi,
    pub(crate) info: Info,
    pub(crate) round_trip: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NetromSocket<'a> {
    pub(crate) user: station::Id,
    pub(crate) destination: Option<station::Id>,
    pub(crate) source: station::Id,
    pub(crate) device: Option<&'a str>,
    pub(crate) state: CircuitState,
    pub(crate) t1: u32,
    pub(crate) t2: u32,
    pub(crate) t4: u32,
    pub(crate) idle: u32,
    pub(crate) n2: u32,
    pub(crate) window: u32,
    pub(crate) snd_q: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RoseSocket<'a> {
    pub(crate) destination: Option<&'a Sockaddr>,
    pub(crate) source: &'a Sockaddr,
    pub(crate) device: Option<&'a str>,
    pub(crate) lci: u32,
    pub(crate) neighbor: usize,
    pub(crate) state: rose::CircuitState,
    pub(crate) t1: u32,
    pub(crate) t2: u32,
    pub(crate) t3: u32,
    pub(crate) holdback: u32,
    pub(crate) idle: u32,
    pub(crate) snd_q: u32,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct NeighborNumbers(HashMap<(port::Name, station::Id), usize>);

#[derive(Debug, Default)]
pub(crate) struct NetromRouting(NeighborNumbers);

#[derive(Debug, Default)]
pub(crate) struct RoseRouting(NeighborNumbers);

struct Node<'a> {
    station: station::Id,
    routes: Vec<&'a Destination>,
}

struct RoseNode<'a> {
    prefix: &'a urf::types::rose::Address,
    digits: u32,
    routes: Vec<&'a Route>,
}

impl File {
    pub(crate) fn read(path: &[u8]) -> Option<Self> {
        if let Some(name) = path.strip_prefix(SYS_NET) {
            return Sysctl::read(name).map(Self::Sysctl);
        }
        let name = path.strip_prefix(NET)?;
        if name == b"dev" {
            return Some(Self::Dev);
        }
        Ax25::read(name)
            .map(Self::Ax25)
            .or_else(|| Netrom::read(name).map(Self::Netrom))
            .or_else(|| Rose::read(name).map(Self::Rose))
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Ax25(file) => file.name(),
            Self::Netrom(file) => file.name(),
            Self::Rose(file) => file.name(),
            Self::Sysctl(file) => file.name(),
        }
    }
}

impl Sysctl {
    pub(crate) fn text(self) -> String {
        match self {
            Self::NetromLinkFailsCount => format!("{NR_DEFAULT_FAILS}\n"),
            Self::NetromObsolescenceCountInitialiser => format!("{NR_DEFAULT_OBS}\n"),
        }
    }
}

impl Family for Sysctl {
    const FILES: &'static [Self] =
        &[Self::NetromLinkFailsCount, Self::NetromObsolescenceCountInitialiser];

    fn name(self) -> &'static str {
        match self {
            Self::NetromLinkFailsCount => "netrom/link_fails_count",
            Self::NetromObsolescenceCountInitialiser => "netrom/obsolescence_count_initialiser",
        }
    }
}

impl Family for Ax25 {
    const FILES: &'static [Self] = &[Self::Sockets, Self::Routes, Self::Calls];

    fn name(self) -> &'static str {
        match self {
            Self::Sockets => "ax25",
            Self::Routes => "ax25_route",
            Self::Calls => "ax25_calls",
        }
    }
}

impl Family for Netrom {
    const FILES: &'static [Self] = &[Self::Sockets, Self::Nodes, Self::Neighbors];

    fn name(self) -> &'static str {
        match self {
            Self::Sockets => "nr",
            Self::Nodes => "nr_nodes",
            Self::Neighbors => "nr_neigh",
        }
    }
}

impl Family for Rose {
    const FILES: &'static [Self] = &[Self::Sockets, Self::Nodes, Self::Neighbors, Self::Routes];

    fn name(self) -> &'static str {
        match self {
            Self::Sockets => "rose",
            Self::Nodes => "rose_nodes",
            Self::Neighbors => "rose_neigh",
            Self::Routes => "rose_routes",
        }
    }
}

impl Ax25Socket<'_> {
    pub(crate) fn line(&self) -> String {
        let Info { n2, t1, t2, t3, idle, data_link, snd_q, paclen, window } = self.info;
        let device = self.device.unwrap_or(NO_DEVICE);
        let source = callsign_with_ssid(self.source);
        let digipeating = starred(self.iamdigi == Iamdigi::On);
        let mut text = format!("{:016x} {device} {source}{digipeating} ", self.magic);
        match self.destination {
            Some(destination) => text.push_str(&callsign_with_ssid(destination)),
            None => text.push_str(NO_DESTINATION),
        }
        for (at, hop) in self.via.iter().enumerate() {
            let _ = write!(text, ",{}{}", callsign_with_ssid(*hop), starred(at < self.repeated));
        }
        let state = data_link as u8;
        let rtt = self.round_trip;
        let _ = writeln!(
            text,
            " {state} {UNREPORTED} {UNREPORTED} {UNREPORTED} {UNREPORTED} {t1} {UNREPORTED} {t2} \
             {UNREPORTED} {t3} {UNREPORTED} {idle} {UNREPORTED} {n2} {rtt} {window} {paclen} \
             {snd_q} {UNREPORTED} {NO_INODE}"
        );
        text
    }
}

impl NetromSocket<'_> {
    pub(crate) fn line(&self) -> String {
        let Self { t1, t2, t4, idle, n2, window, snd_q, .. } = *self;
        let user = callsign_with_ssid(self.user);
        let destination =
            self.destination.map_or_else(|| NO_DESTINATION.to_owned(), callsign_with_ssid);
        let source = callsign_with_ssid(self.source);
        let device = self.device.unwrap_or(NO_DEVICE);
        let state = self.state as u8;
        let none = UNREPORTED;
        format!(
            "{user:<9} {destination:<9} {source:<9} {device:<3}  {none:02X}/{none:02X} \
             {none:02X}/{none:02X} {state:>2} {none:>3} {none:>3} {none:>3} {none:>3}/{t1:03} \
             {none:>2}/{t2:02} {none:>3}/{t4:03} {none:>3}/{idle:03} {none:>2}/{n2:02} \
             {window:>3} {snd_q:>5} {none:>5} {NO_INODE}\n"
        )
    }
}

impl RoseSocket<'_> {
    pub(crate) fn line(&self) -> String {
        let Self { t1, t2, t3, holdback, idle, snd_q, .. } = *self;
        let (destination, destination_call) = match self.destination {
            Some(peer) => (
                peer.address().to_string(),
                peer.called().map_or_else(|| NO_DESTINATION.to_owned(), callsign_with_ssid),
            ),
            None => (NO_DESTINATION.to_owned(), NO_DESTINATION.to_owned()),
        };
        let source = self.source.address().to_string();
        let source_call =
            self.source.called().map_or_else(|| NULL_CALLSIGN.to_owned(), callsign_with_ssid);
        let device = self.device.unwrap_or(NO_DEVICE);
        let lci = self.lci & LCI;
        let neighbor = self.neighbor;
        let state = self.state as u8;
        let none = UNREPORTED;
        format!(
            "{destination:<10} {destination_call:<9} {source:<10} {source_call:<9} {device:<5} \
             {lci:03X} {neighbor:05}  {state}  {none}  {none}  {none} {none:>3} {t1:>3} {t2:>3} \
             {t3:>3} {holdback:>3} {none:>3}/{idle:03} {snd_q:>5} {none:>5} {NO_INODE}\n"
        )
    }
}

pub(crate) fn rose_sockets(lines: &[String]) -> String {
    let mut text = ROSE_SOCKETS.to_owned();
    text.extend(lines.iter().map(String::as_str));
    text
}

pub(crate) fn netrom_sockets(lines: &[String]) -> String {
    let mut text = NETROM_SOCKETS.to_owned();
    text.extend(lines.iter().map(String::as_str));
    text
}

pub(crate) fn ax25_routes<'a>(
    heard: &[NeighborStatus],
    device: impl Fn(&port::Name) -> Option<&'a str>,
) -> String {
    let mut text = AX25_ROUTES.to_owned();
    for status in heard {
        let neighbor = &status.neighbor;
        let device = device(&neighbor.port).unwrap_or(NO_DEVICE);
        let _ = write!(text, "{:<9} {device:<4}{NO_IP_MODE}", callsign_with_ssid(neighbor.address));
        for hop in neighbor.via.iter() {
            let _ = write!(text, " {}", callsign_with_ssid(*hop));
        }
        text.push('\n');
    }
    text
}

pub(crate) fn ax25_calls(users: &[User]) -> String {
    let mut text = format!("Policy: {DEFAULT_POLICY}\n");
    for user in users {
        let _ = writeln!(text, "{:>6} {}", user.uid.as_raw(), callsign_with_ssid(user.id));
    }
    text
}

impl NeighborNumbers {
    pub(crate) fn of(&self, port: &port::Name, neighbor: station::Id) -> Option<usize> {
        self.0.get(&(port.clone(), neighbor)).copied()
    }

    fn number(&mut self, port: &port::Name, neighbor: station::Id) -> usize {
        let next = self.0.len() + 1;
        *self.0.entry((port.clone(), neighbor)).or_insert(next)
    }
}

impl NetromRouting {
    pub(crate) fn nodes(&mut self, destinations: &[Destination]) -> String {
        let mut text = NODES.to_owned();
        for node in nodes(destinations) {
            self.node(&mut text, &node);
        }
        text
    }

    pub(crate) fn neighbors<'a>(
        &mut self,
        heard: &[NeighborStatus],
        destinations: &[Destination],
        device: impl Fn(&port::Name) -> Option<&'a str>,
    ) -> String {
        let routes: Vec<&Destination> =
            nodes(destinations).into_iter().flat_map(|node| node.routes).collect();
        let mut text = NEIGHBORS.to_owned();
        for status in heard {
            let Some(quality) = status.quality else { continue };
            let neighbor = &status.neighbor;
            let through = |route: &&&Destination| {
                route.port == neighbor.port && route.neighbor == neighbor.address
            };
            let count = routes.iter().filter(through).count();
            let device = device(&neighbor.port).unwrap_or(NO_DEVICE);
            self.neighbor(&mut text, neighbor, quality, count, device);
        }
        text
    }

    fn neighbor(
        &mut self,
        text: &mut String,
        neighbor: &Neighbor,
        quality: u8,
        count: usize,
        device: &str,
    ) {
        let locked = u8::from(neighbor.netrom.as_ref().is_some_and(|set| set.quality.is_some()));
        let number = self.0.number(&neighbor.port, neighbor.address);
        let _ = write!(
            text,
            "{number:05} {:<9} {device:<4}  {quality:>3}    {locked}   {count:>3}    {NEVER_FAILED:>3}",
            callsign_with_ssid(neighbor.address)
        );
        for hop in neighbor.via.iter() {
            let _ = write!(text, " {}", callsign_with_ssid(*hop));
        }
        text.push('\n');
    }

    fn node(&mut self, text: &mut String, node: &Node<'_>) {
        let alias = node.routes.first().and_then(|best| best.aliases.first());
        let alias = alias.map_or(NO_ALIAS, Alias::as_str);
        let count = node.routes.len();
        let _ =
            write!(text, "{:<9} {alias:<7}  {IN_USE} {count}", callsign_with_ssid(node.station));
        for route in &node.routes {
            let number = self.0.number(&route.port, route.neighbor);
            let quality = route.quality.get();
            let _ = write!(text, "  {quality:>3}   {} {number:05}", obsolescence(route.word));
        }
        text.push('\n');
    }
}

impl RoseNode<'_> {
    fn covers(&self, route: &Route) -> bool {
        let significant = self.digits as usize;
        self.digits == route.digits.get()
            && self.prefix.nibbles()[..significant] == route.prefix.nibbles()[..significant]
    }
}

impl RoseRouting {
    pub(crate) fn nodes(&mut self, routes: &[Route]) -> String {
        self.number_routes(routes);
        let mut text = ROSE_NODES.to_owned();
        for node in rose_nodes(routes) {
            let count = node.routes.len();
            let _ = write!(text, "{:<10} {:04} {count}", node.prefix.digits(), node.digits);
            for route in &node.routes {
                let _ = write!(text, " {:05}", self.0.number(&route.port, route.neighbor));
            }
            text.push('\n');
        }
        text
    }

    pub(crate) fn neighbors<'a>(
        &mut self,
        heard: &[NeighborStatus],
        routes: &[Route],
        device: impl Fn(&port::Name) -> Option<&'a str>,
    ) -> String {
        self.number_routes(routes);
        let nodes = rose_nodes(routes);
        let mut listed: Vec<&Route> = Vec::new();
        let mut text = ROSE_NEIGHBORS.to_owned();
        for route in routes {
            if listed.iter().any(|named| same_neighbor(named, route)) {
                continue;
            }
            listed.push(route);
            let in_nodes = nodes.iter().flat_map(|node| &node.routes);
            let count = in_nodes.filter(|named| same_neighbor(named, route)).count();
            let neighbor = heard
                .iter()
                .map(|status| &status.neighbor)
                .find(|neighbor| neighbor.port == route.port && neighbor.address == route.neighbor);
            let device = device(&route.port).unwrap_or(NO_DEVICE);
            self.neighbor(&mut text, route, count, device, neighbor);
        }
        text
    }

    pub(crate) fn numbers(&mut self, routes: &[Route]) -> NeighborNumbers {
        self.number_routes(routes);
        self.0.clone()
    }

    fn number_routes(&mut self, routes: &[Route]) {
        for route in routes {
            self.0.number(&route.port, route.neighbor);
        }
    }

    fn neighbor(
        &mut self,
        text: &mut String,
        route: &Route,
        count: usize,
        device: &str,
        heard: Option<&Neighbor>,
    ) {
        let number = self.0.number(&route.port, route.neighbor);
        let _ = write!(
            text,
            "{number:05} {:<9} {device:<4}   {count:>3} {UNREPORTED:>3}  {DTE:>3}     \
             {NOT_RESTARTED:>3} {UNREPORTED:>3} {UNREPORTED:>3}",
            callsign_with_ssid(route.neighbor)
        );
        for hop in heard.iter().flat_map(|neighbor| neighbor.via.iter()) {
            let _ = write!(text, " {}", callsign_with_ssid(*hop));
        }
        text.push('\n');
    }
}

fn nodes(destinations: &[Destination]) -> Vec<Node<'_>> {
    let mut nodes: Vec<Node<'_>> = Vec::new();
    for route in destinations {
        match nodes.iter_mut().find(|node| node.station == route.station) {
            Some(node) => node.routes.push(route),
            None => nodes.push(Node { station: route.station, routes: vec![route] }),
        }
    }
    for node in &mut nodes {
        node.routes.sort_by_key(|route| Reverse(route.quality));
        node.routes.truncate(ROUTES);
    }
    nodes
}

fn rose_nodes(routes: &[Route]) -> Vec<RoseNode<'_>> {
    let mut nodes: Vec<RoseNode<'_>> = Vec::new();
    for route in routes {
        match nodes.iter_mut().find(|node| node.covers(route)) {
            Some(node) if node.routes.len() < ROUTES => node.routes.push(route),
            Some(_) => {}
            None => nodes.push(RoseNode {
                prefix: &route.prefix,
                digits: route.digits.get(),
                routes: vec![route],
            }),
        }
    }
    nodes.sort_by_key(|node| Reverse(node.digits));
    nodes
}

fn same_neighbor(one: &Route, other: &Route) -> bool {
    one.port == other.port && one.neighbor == other.neighbor
}

fn starred(marked: bool) -> &'static str {
    if marked { "*" } else { "" }
}

fn callsign_with_ssid(id: station::Id) -> String {
    format!("{}-{}", id.callsign(), u8::from(id.ssid()))
}

fn obsolescence(word: Word) -> u8 {
    match word {
        Word::Netrom { obsolescence } => obsolescence,
        Word::Inp3 { .. } => 0,
    }
}

#[cfg(test)]
mod tests;
