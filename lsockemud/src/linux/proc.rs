// SPDX-License-Identifier: ISC

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt::Write;

use urf::types::netrom::Alias;
use urf::types::netrom::routing::{Destination, Word};
use urf::types::{port, station};
use urf::wire::station::{Neighbor, NeighborStatus};

use crate::config::User;
use crate::linux::ax25::Info;
use crate::linux::netrom::CircuitState;
use crate::linux::rose::{self, Sockaddr};

const NET: &[u8] = b"/proc/net/";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum File {
    Dev,
    Ax25(Ax25),
    Netrom(Netrom),
    Rose(Rose),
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ax25Socket<'a> {
    pub(crate) magic: u64,
    pub(crate) device: Option<&'a str>,
    pub(crate) source: station::Id,
    pub(crate) destination: Option<station::Id>,
    pub(crate) via: &'a [station::Id],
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
    pub(crate) state: rose::CircuitState,
    pub(crate) t1: u32,
    pub(crate) t2: u32,
    pub(crate) t3: u32,
    pub(crate) holdback: u32,
    pub(crate) idle: u32,
    pub(crate) snd_q: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Neighbors(HashMap<(port::Name, station::Id), usize>);

struct Node<'a> {
    station: station::Id,
    routes: Vec<&'a Destination>,
}

impl File {
    pub(crate) fn read(path: &[u8]) -> Option<Self> {
        match path.strip_prefix(NET)? {
            b"dev" => Some(Self::Dev),
            b"ax25" => Some(Self::Ax25(Ax25::Sockets)),
            b"ax25_route" => Some(Self::Ax25(Ax25::Routes)),
            b"ax25_calls" => Some(Self::Ax25(Ax25::Calls)),
            b"nr" => Some(Self::Netrom(Netrom::Sockets)),
            b"nr_nodes" => Some(Self::Netrom(Netrom::Nodes)),
            b"nr_neigh" => Some(Self::Netrom(Netrom::Neighbors)),
            b"rose" => Some(Self::Rose(Rose::Sockets)),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Ax25(Ax25::Sockets) => "ax25",
            Self::Ax25(Ax25::Routes) => "ax25_route",
            Self::Ax25(Ax25::Calls) => "ax25_calls",
            Self::Netrom(Netrom::Sockets) => "nr",
            Self::Netrom(Netrom::Nodes) => "nr_nodes",
            Self::Netrom(Netrom::Neighbors) => "nr_neigh",
            Self::Rose(Rose::Sockets) => "rose",
        }
    }
}

impl Ax25Socket<'_> {
    pub(crate) fn line(&self) -> String {
        let Info { n2, t1, t2, t3, idle, data_link, snd_q, paclen, window } = self.info;
        let device = self.device.unwrap_or(NO_DEVICE);
        let mut text = format!("{:016x} {device} {} ", self.magic, call(self.source));
        match self.destination {
            Some(destination) => text.push_str(&call(destination)),
            None => text.push_str(NO_DESTINATION),
        }
        for hop in self.via {
            let _ = write!(text, ",{}", call(*hop));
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
        let user = call(self.user);
        let destination = self.destination.map_or_else(|| NO_DESTINATION.to_owned(), call);
        let source = call(self.source);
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
                peer.called().map_or_else(|| NO_DESTINATION.to_owned(), call),
            ),
            None => (NO_DESTINATION.to_owned(), NO_DESTINATION.to_owned()),
        };
        let source = self.source.address().to_string();
        let source_call = self.source.called().map_or_else(|| NULL_CALLSIGN.to_owned(), call);
        let device = self.device.unwrap_or(NO_DEVICE);
        let lci = self.lci & LCI;
        let state = self.state as u8;
        let none = UNREPORTED;
        format!(
            "{destination:<10} {destination_call:<9} {source:<10} {source_call:<9} {device:<5} \
             {lci:03X} {none:05}  {state}  {none}  {none}  {none} {none:>3} {t1:>3} {t2:>3} \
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
        let _ = write!(text, "{:<9} {device:<4}{NO_IP_MODE}", call(neighbor.address));
        for hop in neighbor.via.iter() {
            let _ = write!(text, " {}", call(*hop));
        }
        text.push('\n');
    }
    text
}

pub(crate) fn ax25_calls(users: &[User]) -> String {
    let mut text = format!("Policy: {DEFAULT_POLICY}\n");
    for user in users {
        let _ = writeln!(text, "{:>6} {}", user.uid.as_raw(), call(user.id));
    }
    text
}

impl Neighbors {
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
        let number = self.number(&neighbor.port, neighbor.address);
        let _ = write!(
            text,
            "{number:05} {:<9} {device:<4}  {quality:>3}    {locked}   {count:>3}    {NEVER_FAILED:>3}",
            call(neighbor.address)
        );
        for hop in neighbor.via.iter() {
            let _ = write!(text, " {}", call(*hop));
        }
        text.push('\n');
    }

    fn node(&mut self, text: &mut String, node: &Node<'_>) {
        let alias = node.routes.first().and_then(|best| best.aliases.first());
        let alias = alias.map_or(NO_ALIAS, Alias::as_str);
        let count = node.routes.len();
        let _ = write!(text, "{:<9} {alias:<7}  {IN_USE} {count}", call(node.station));
        for route in &node.routes {
            let number = self.number(&route.port, route.neighbor);
            let quality = route.quality.get();
            let _ = write!(text, "  {quality:>3}   {} {number:05}", obsolescence(route.word));
        }
        text.push('\n');
    }

    fn number(&mut self, port: &port::Name, neighbor: station::Id) -> usize {
        let next = self.0.len() + 1;
        *self.0.entry((port.clone(), neighbor)).or_insert(next)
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

fn call(id: station::Id) -> String {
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
