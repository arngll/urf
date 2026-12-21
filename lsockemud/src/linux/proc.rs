// SPDX-License-Identifier: ISC

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt::Write;

use urf::types::netrom::Alias;
use urf::types::netrom::routing::{Destination, Word};
use urf::types::{port, station};
use urf::wire::station::{Neighbor, NeighborStatus};

const NET: &[u8] = b"/proc/net/";

const NODES: &str = "callsign  mnemonic w n qual obs neigh qual obs neigh qual obs neigh\n";
const NEIGHBORS: &str = "addr  callsign  dev  qual lock count failed digipeaters\n";
const ROUTES: usize = 3;
const IN_USE: usize = 1;
const NO_ALIAS: &str = "*";
const NO_DEVICE: &str = "???";
const NEVER_FAILED: u8 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum File {
    Dev,
    NetromNodes,
    NetromNeighbors,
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
            b"nr_nodes" => Some(Self::NetromNodes),
            b"nr_neigh" => Some(Self::NetromNeighbors),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::NetromNodes => "nr_nodes",
            Self::NetromNeighbors => "nr_neigh",
        }
    }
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
