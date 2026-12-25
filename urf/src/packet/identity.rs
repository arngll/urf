// SPDX-License-Identifier: ISC

pub(crate) mod parse;

use std::collections::BTreeSet;

use crate::ax25::wire::Path;
use crate::netrom::routing::Quality;
use crate::netrom::wire::NeighborSettings;
use crate::netrom::{self, Alias};
use crate::packet::link::Mode;
use crate::packet::{Control, Error};
use crate::rose::{Address, MaxCalls};
use crate::station::wire::{
    Configure, Neighbor, NeighborOptions, NeighborRemove, NeighborStatus, PortIdentity, RouteRemove,
};
use crate::station::{self, Id};
use crate::{arngll, port, rose};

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
    pub node: rose::wire::Node,
    pub routes: Vec<rose::wire::Route>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortNeighbor {
    pub address: Id,
    pub via: Path,
    pub mode: Option<Mode>,
    pub max_calls: Option<MaxCalls>,
    pub options: NeighborOptions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub identity: PortIdentity,
    pub neighbors: Vec<PortNeighbor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reserve {
    pub netrom: BTreeSet<Id>,
    pub rose: BTreeSet<Address>,
}

impl Reserve {
    pub(crate) const PLACE: &str = "the reserve stanza";

    #[cfg(feature = "full")]
    pub(crate) fn netrom_free(&self, address: Id, holder: &str) -> Result<(), NamedTwice> {
        if self.netrom.contains(&address) {
            return Err(NamedTwice::new(address, Self::PLACE, holder));
        }
        Ok(())
    }

    #[cfg(feature = "full")]
    pub(crate) fn rose_free(&self, address: Address, holder: &str) -> Result<(), NamedTwice> {
        if self.rose.contains(&address) {
            return Err(NamedTwice::new(address, Self::PLACE, holder));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.netrom.is_empty() && self.rose.is_empty()
    }

    pub(crate) fn beside(
        &self,
        netrom: Option<&Netrom>,
        rose: Option<&Rose>,
    ) -> Result<(), Refused> {
        for address in &self.netrom {
            netrom_beside(*address, Self::PLACE, netrom)?;
        }
        for address in &self.rose {
            rose_beside(*address, Self::PLACE, rose)?;
        }
        Ok(())
    }
}

pub(crate) fn netrom_beside(
    address: Id,
    holder: &str,
    netrom: Option<&Netrom>,
) -> Result<(), Refused> {
    let node = netrom.ok_or_else(|| needed("netrom", holder, address))?;
    if node.id == address {
        return Err(NamedTwice::new(address, "the netrom block", holder).into());
    }
    Ok(())
}

pub(crate) fn rose_beside(
    address: Address,
    holder: &str,
    rose: Option<&Rose>,
) -> Result<(), Refused> {
    let rose = rose.ok_or_else(|| needed("rose", holder, address))?;
    if rose.node.all_addresses().contains(address) {
        return Err(NamedTwice::new(address, "the rose block", holder).into());
    }
    Ok(())
}

fn needed(block: &str, holder: &str, address: impl std::fmt::Display) -> Refused {
    Refused::Missing(format!("{block}, which {holder} needs for {address}"))
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{first} and {second} are both configured at {address}")]
pub struct NamedTwice {
    address: String,
    first: String,
    second: String,
}

impl NamedTwice {
    pub(crate) fn new(address: impl std::fmt::Display, first: &str, second: &str) -> Self {
        Self { address: address.to_string(), first: first.to_owned(), second: second.to_owned() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("missing required parameter: {0}")]
    Missing(String),
    #[error("invalid value for {}: '{}' ({})", .0.key, .0.value, .0.reason)]
    Invalid(crate::kdl::Invalid),
    #[error(transparent)]
    NamedTwice(#[from] NamedTwice),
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
    pub packetd: Option<crate::dial::SocketPath>,
    pub identity: Identity,
}

impl File {
    pub fn parse(text: &str) -> Result<Self, FileError> {
        parse::file(text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub station: station::wire::Identity,
    pub neighbors: Vec<Neighbor>,
    pub routes: Vec<rose::wire::Route>,
}

impl Identity {
    pub fn new(
        netrom: Option<&Netrom>,
        rose: Option<&Rose>,
        arngll: Option<arngll::Address>,
        ports: &[Port],
        reserve: &Reserve,
    ) -> Self {
        let routes = rose.map_or_else(Vec::new, |rose| rose.routes.clone());
        Self {
            station: station::wire::Identity {
                netrom: netrom.map(|n| netrom::wire::Node {
                    id: n.id,
                    alias: n.alias,
                    addresses: reserve.netrom.clone(),
                }),
                rose: rose.map(|rose| {
                    let mut node = rose.node.clone();
                    node.coverage.extend(&reserve.rose);
                    node
                }),
                arngll,
                ports: ports.iter().map(|port| port.identity.clone()).collect(),
            },
            neighbors: neighbors(netrom.map_or(&[], |netrom| &netrom.routes), &routes, ports),
            routes,
        }
    }

    pub async fn apply(&self, control: &Control) -> Result<u64, Error> {
        let routed = match self.apply_neighbors_and_routes(control).await {
            Err(why) if why.is_out_of_reach() => return Err(why),
            routed => routed,
        };
        let configure = Configure { identity: self.station.clone(), expected_generation: None };
        let generation = control.configure(configure).await?;
        routed.map(|()| generation)
    }

    async fn apply_neighbors_and_routes(&self, control: &Control) -> Result<(), Error> {
        for stale in stale_routes(&control.routes().await?.rose, &self.routes) {
            control.route_remove(stale).await?;
        }
        for stale in stale_neighbors(&control.neighbors().await?, &self.neighbors) {
            control.neighbor_remove(stale).await?;
        }
        for neighbor in &self.neighbors {
            control.neighbor_add(neighbor.clone()).await?;
        }
        for route in &self.routes {
            control.route_add(route.clone()).await?;
        }
        Ok(())
    }
}

fn same(a: &Neighbor, b: &Neighbor) -> bool {
    (a.address, &a.port) == (b.address, &b.port)
}

fn neighbor(address: Id, port: &port::Name, netrom: Option<NeighborSettings>) -> Neighbor {
    Neighbor {
        port: port.clone(),
        address,
        via: Path::DIRECT,
        mode: None,
        netrom,
        max_calls: None,
        options: NeighborOptions::default(),
    }
}

fn neighbors(netrom: &[NetromRoute], rose: &[rose::wire::Route], ports: &[Port]) -> Vec<Neighbor> {
    let netrom = netrom.iter().map(|r| {
        let settings = NeighborSettings { quality: Some(r.quality), inp3: r.inp3 };
        neighbor(r.neighbor, &r.port, Some(settings))
    });
    let mut named: Vec<Neighbor> = netrom.collect();
    for route in rose {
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
    port.neighbors.iter().map(|PortNeighbor { address, via, mode, max_calls, options }| Neighbor {
        via: via.clone(),
        mode: *mode,
        max_calls: *max_calls,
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

fn stale_routes(there: &[rose::wire::Route], wanted: &[rose::wire::Route]) -> Vec<RouteRemove> {
    let mut kept: Vec<&rose::wire::Route> = Vec::new();
    let mut stale = Vec::new();
    for route in there {
        let before = kept.iter().filter(|other| other.is_alternate_of(route)).count();
        let next = wanted.iter().filter(|other| other.is_alternate_of(route)).nth(before);
        if next.is_some_and(|next| next.same_as(route)) {
            kept.push(route);
        } else {
            stale.push(RouteRemove::Rose(route.clone()));
        }
    }
    stale
}

#[cfg(test)]
mod tests;
