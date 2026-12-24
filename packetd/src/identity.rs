// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};

use protocol::netrom::routing::Via;
use urf::types::arngll;
use urf::types::netrom::routing::Quality;
use urf::types::netrom::{Addresses, Alias};
use urf::types::rose::{Address, MaxCalls, Prefix};
use urf::types::station;
use urf::wire::Bounded;
use urf::wire::ax25::Path;
use urf::wire::link::Mode;
use urf::wire::netrom::NeighborSettings;
use urf::wire::rose::FarEnds;
use urf::wire::station::NeighborOptions;

use crate::port;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NetromNode {
    pub(crate) address: station::Id,
    pub(crate) alias: Alias,
    pub(crate) own_addresses: BTreeSet<station::Id>,
}

impl NetromNode {
    pub(crate) fn addresses(&self) -> Addresses {
        Addresses::new(self.address, self.own_addresses.clone())
    }

    pub(crate) fn only_gains_addresses_on(&self, other: &Self) -> bool {
        self.address == other.address
            && self.alias == other.alias
            && self.own_addresses.is_superset(&other.own_addresses)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoseNode {
    pub(crate) ax25: station::Id,
    pub(crate) address: Address,
    pub(crate) coverage: Vec<Address>,
    pub(crate) far_ends: FarEnds,
}

impl RoseNode {
    pub(crate) fn is_at(&self, address: Address) -> bool {
        self.address == address || self.coverage.contains(&address)
    }

    pub(crate) fn differs_only_in_far_ends(&self, other: &Self) -> bool {
        *self == Self { far_ends: self.far_ends.clone(), ..other.clone() }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PortIdentity {
    pub(crate) address: Option<station::Id>,
    pub(crate) digipeat: Vec<station::Id>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Identity {
    pub(crate) netrom: Option<NetromNode>,
    pub(crate) rose: Option<RoseNode>,
    pub(crate) arngll: Option<arngll::Address>,
    pub(crate) ports: BTreeMap<port::Num, PortIdentity>,
}

impl Identity {
    pub(crate) fn answers_on(&self, port: port::Num) -> port::Answers {
        let named = self.ports.get(&port);
        let address = named.and_then(|p| p.address).or_else(|| self.node_address());
        port::Answers {
            address,
            digipeat: address.and(named.map(|p| p.digipeat.clone())).unwrap_or_default(),
            netrom: self.netrom_address(),
            rose: self.rose_address(),
            hamaddr: self.arngll.map(arngll::Address::ham_addr),
        }
    }

    fn node_address(&self) -> Option<station::Id> {
        self.netrom_address().or_else(|| self.rose_address())
    }

    fn netrom_address(&self) -> Option<station::Id> {
        self.netrom.as_ref().map(|n| n.address)
    }

    fn rose_address(&self) -> Option<station::Id> {
        self.rose.as_ref().map(|r| r.ax25)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Applied {
    Changed(u64),
    Unchanged(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Changed {
    pub(crate) generation: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Configured {
    generation: u64,
    identity: Identity,
}

impl Configured {
    pub(crate) fn configure(
        &mut self,
        expected: Option<u64>,
        identity: Identity,
    ) -> Result<Applied, Changed> {
        if expected.is_some_and(|expected| expected != self.generation) {
            return Err(Changed { generation: self.generation });
        }
        if self.generation > 0 && identity == self.identity {
            return Ok(Applied::Unchanged(self.generation));
        }
        self.generation += 1;
        self.identity = identity;
        Ok(Applied::Changed(self.generation))
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn identity(&self) -> &Identity {
        &self.identity
    }
}

/// A configured neighbor, locked: never aged out, derated, or
/// replaced, and its link is placed at start and kept up.  With
/// `inp3`, an INP3 neighbor: its link is measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StaticRoute {
    pub(crate) neighbor: station::Id,
    pub(crate) port: port::Num,
    pub(crate) quality: Option<Quality>,
    pub(crate) inp3: bool,
}

impl StaticRoute {
    pub(crate) fn via(&self) -> Via<port::Num> {
        Via { id: self.neighbor, port: self.port }
    }
}

/// A static ROSE route: addresses whose first `digits` digits are the
/// prefix's are reached through `neighbor` on `port`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoseRoute {
    pub(crate) prefix: Address,
    pub(crate) digits: Bounded<0, 10>,
    pub(crate) neighbor: station::Id,
    pub(crate) port: port::Num,
}

impl RoseRoute {
    pub(crate) fn via(&self) -> Via<port::Num> {
        Via { id: self.neighbor, port: self.port }
    }

    fn counted(&self) -> Prefix {
        self.prefix.prefix(self.digits.get())
    }

    fn same_as(&self, other: &Self) -> bool {
        self.counted() == other.counted() && self.via() == other.via()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub(crate) at: Via<port::Num>,
    pub(crate) via: Path,
    pub(crate) mode: Option<Mode>,
    pub(crate) netrom: Option<NeighborSettings>,
    pub(crate) max_calls: Option<MaxCalls>,
    pub(crate) options: NeighborOptions,
}

impl Neighbor {
    pub(crate) fn static_route(&self) -> Option<StaticRoute> {
        let NeighborSettings { quality, inp3 } = self.netrom?;
        Some(StaticRoute { neighbor: self.at.id, port: self.at.port, quality, inp3 })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotRemoved {
    Unknown,
    InUse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnknownNeighbor;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Routes {
    neighbors: BTreeMap<Via<port::Num>, Neighbor>,
    rose: Vec<RoseRoute>,
}

impl Routes {
    pub(crate) fn add_neighbor(&mut self, neighbor: Neighbor) -> Option<Neighbor> {
        self.neighbors.insert(neighbor.at, neighbor)
    }

    pub(crate) fn remove_neighbor(&mut self, at: Via<port::Num>) -> Result<Neighbor, NotRemoved> {
        if self.rose.iter().any(|route| route.via() == at) {
            return Err(NotRemoved::InUse);
        }
        self.neighbors.remove(&at).ok_or(NotRemoved::Unknown)
    }

    pub(crate) fn neighbor(&self, at: Via<port::Num>) -> Option<&Neighbor> {
        self.neighbors.get(&at)
    }

    pub(crate) fn neighbors(&self) -> impl Iterator<Item = &Neighbor> {
        self.neighbors.values()
    }

    pub(crate) fn static_routes(&self) -> Vec<StaticRoute> {
        self.neighbors().filter_map(Neighbor::static_route).collect()
    }

    pub(crate) fn add_rose(&mut self, route: RoseRoute) -> Result<(), UnknownNeighbor> {
        if !self.neighbors.contains_key(&route.via()) {
            return Err(UnknownNeighbor);
        }
        if !self.has_rose(&route) {
            self.rose.push(route);
        }
        Ok(())
    }

    fn has_rose(&self, route: &RoseRoute) -> bool {
        self.rose.iter().any(|there| there.same_as(route))
    }

    pub(crate) fn remove_rose(&mut self, route: &RoseRoute) -> bool {
        let before = self.rose.len();
        self.rose.retain(|there| !there.same_as(route));
        self.rose.len() != before
    }

    pub(crate) fn rose(&self) -> &[RoseRoute] {
        &self.rose
    }

    /// The route table the ROSE routes make, longest mask first.
    pub(crate) fn rose_table(&self) -> protocol::rose::route::Routes<Via<port::Num>> {
        let mut routes = protocol::rose::route::Routes::default();
        for route in &self.rose {
            routes.add(route.counted(), route.via());
        }
        routes
    }
}

#[cfg(test)]
mod tests;
