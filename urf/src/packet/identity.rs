// SPDX-License-Identifier: ISC

pub(crate) mod parse;

use crate::packet::{Error, Handle};
use crate::types::netrom::Alias;
use crate::types::netrom::routing::Quality;
use crate::types::station::Id;
use crate::types::{arngll, port};
use crate::wire::ax25::Path;
use crate::wire::link::Mode;
use crate::wire::netrom::{self, NeighborSettings};
use crate::wire::rose;
use crate::wire::station::{
    self, Configure, Neighbor, NeighborOptions, NeighborRemove, NeighborStatus, PortIdentity,
    RouteRemove,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetromRoute {
    pub neighbor: Id,
    pub port: port::Name,
    pub quality: Quality,
    pub inp3: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Netrom {
    pub id: Id,
    pub alias: Option<Alias>,
    pub routes: Vec<NetromRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rose {
    pub node: rose::Node,
    pub routes: Vec<rose::RouteEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortNeighbor {
    pub address: Id,
    pub via: Path,
    pub mode: Option<Mode>,
    pub options: NeighborOptions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub identity: PortIdentity,
    pub neighbors: Vec<PortNeighbor>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("missing required parameter: {0}")]
    Missing(String),
    #[error("invalid value for {}: '{}' ({})", .0.key, .0.value, .0.reason)]
    Invalid(crate::kdl::Invalid),
}

impl From<crate::kdl::Invalid> for Refused {
    fn from(invalid: crate::kdl::Invalid) -> Self {
        Self::Invalid(invalid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    #[error("not KDL: {0}")]
    Kdl(String),
    #[error(transparent)]
    Schema(#[from] crate::kdl::schema::Mismatches),
    #[error(transparent)]
    Refused(#[from] Refused),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub packetd: Option<crate::dial::Address>,
    pub identity: Identity,
}

impl File {
    pub fn parse(text: &str) -> Result<Self, FileError> {
        parse::file(text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub station: station::Identity,
    pub neighbors: Vec<Neighbor>,
    pub routes: Vec<rose::RouteEntry>,
}

impl Identity {
    pub fn new(
        netrom: Option<&Netrom>,
        rose: Option<&Rose>,
        arngll: Option<arngll::Address>,
        ports: &[Port],
    ) -> Self {
        let routes = routes(rose.map_or(&[], |rose| &rose.routes));
        Self {
            station: station::Identity {
                netrom: netrom.map(|n| netrom::Node { address: n.id, alias: n.alias }),
                rose: rose.map(|rose| rose.node.clone()),
                arngll,
                ports: ports.iter().map(|port| port.identity.clone()).collect(),
            },
            neighbors: neighbors(netrom.map_or(&[], |netrom| &netrom.routes), &routes, ports),
            routes,
        }
    }

    pub async fn apply(&self, handle: &Handle) -> Result<u64, Error> {
        let configure = Configure { identity: self.station.clone(), expected_generation: None };
        let generation = handle.configure(configure).await?;
        let there = handle.routes().await?.rose;
        for stale in stale_routes(&there, &self.routes) {
            handle.route_remove(stale).await?;
        }
        for stale in stale_neighbors(&handle.neighbors().await?, &self.neighbors) {
            handle.neighbor_remove(stale).await?;
        }
        for neighbor in &self.neighbors {
            handle.neighbor_add(neighbor.clone()).await?;
        }
        for entry in unsent_routes(&there, &self.routes) {
            handle.route_add(entry).await?;
        }
        Ok(generation)
    }
}

fn same(a: &Neighbor, b: &Neighbor) -> bool {
    (a.address, &a.port) == (b.address, &b.port)
}

fn neighbor(address: Id, port: &port::Name, netrom: Option<NeighborSettings>) -> Neighbor {
    let options = NeighborOptions::default();
    Neighbor { port: port.clone(), address, via: Path::DIRECT, mode: None, netrom, options }
}

fn listed_in<'a>(
    entries: &'a [rose::RouteEntry],
    route: &rose::Route,
) -> Option<&'a rose::RouteEntry> {
    entries.iter().find(|entry| entry.route.same_as(route))
}

fn unsent_routes(there: &[rose::RouteEntry], wanted: &[rose::RouteEntry]) -> Vec<rose::RouteEntry> {
    let sent = |entry: &&rose::RouteEntry| {
        listed_in(there, &entry.route).is_some_and(|listed| listed.options == entry.options)
    };
    wanted.iter().filter(|entry| !sent(entry)).cloned().collect()
}

fn routes(given: &[rose::RouteEntry]) -> Vec<rose::RouteEntry> {
    let mut routes: Vec<rose::RouteEntry> = Vec::new();
    for entry in given {
        match routes.iter_mut().find(|there| there.route.same_as(&entry.route)) {
            Some(there) => there.options.clone_from(&entry.options),
            None => routes.push(entry.clone()),
        }
    }
    routes
}

fn neighbors(netrom: &[NetromRoute], rose: &[rose::RouteEntry], ports: &[Port]) -> Vec<Neighbor> {
    let netrom = netrom.iter().map(|r| {
        let settings = NeighborSettings { quality: Some(r.quality), inp3: r.inp3 };
        neighbor(r.neighbor, &r.port, Some(settings))
    });
    let mut named: Vec<Neighbor> = netrom.collect();
    for rose::RouteEntry { route, .. } in rose {
        let through = neighbor(route.neighbor, &route.port, None);
        if !named.iter().any(|n| same(n, &through)) {
            named.push(through);
        }
    }
    for listed in ports.iter().flat_map(listed) {
        match named.iter_mut().find(|n| same(n, &listed)) {
            Some(there) => *there = Neighbor { netrom: there.netrom, ..listed },
            None => named.push(listed),
        }
    }
    named
}

fn listed(port: &Port) -> impl Iterator<Item = Neighbor> {
    port.neighbors.iter().map(|PortNeighbor { address, via, mode, options }| Neighbor {
        via: via.clone(),
        mode: *mode,
        options: options.clone(),
        ..neighbor(*address, &port.identity.port, None)
    })
}

fn stale_neighbors(table: &[NeighborStatus], wanted: &[Neighbor]) -> Vec<NeighborRemove> {
    table
        .iter()
        .filter(|status| status.configured)
        .map(|status| &status.neighbor)
        .filter(|there| !wanted.iter().any(|w| same(w, there)))
        .map(|there| NeighborRemove { port: there.port.clone(), address: there.address })
        .collect()
}

fn stale_routes(there: &[rose::RouteEntry], wanted: &[rose::RouteEntry]) -> Vec<RouteRemove> {
    there
        .iter()
        .filter(|entry| listed_in(wanted, &entry.route).is_none())
        .map(route_remove)
        .collect()
}

fn route_remove(entry: &rose::RouteEntry) -> RouteRemove {
    RouteRemove::Rose(entry.route.clone())
}

#[cfg(test)]
mod tests;
