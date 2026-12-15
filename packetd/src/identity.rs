// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use protocol::netrom::routing::Via;
use protocol::rose::route::Mask;
use urf::types::arngll;
use urf::types::netrom::Alias;
use urf::types::netrom::routing::Quality;
use urf::types::rose::Address;
use urf::types::station;

use crate::port;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NetromNode {
    pub(crate) callsign: station::Id,
    pub(crate) alias: Alias,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoseNode {
    pub(crate) callsign: station::Id,
    pub(crate) address: Address,
    pub(crate) coverage: Vec<Address>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PortIdentity {
    pub(crate) callsign: Option<station::Id>,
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
        let callsign = named.and_then(|p| p.callsign).or_else(|| self.node_callsign());
        port::Answers {
            callsign,
            digipeat: callsign.and(named.map(|p| p.digipeat.clone())).unwrap_or_default(),
            hamaddr: self.arngll.map(arngll::Address::ham_addr),
        }
    }

    fn node_callsign(&self) -> Option<station::Id> {
        self.netrom.as_ref().map(|n| n.callsign).or_else(|| self.rose.as_ref().map(|r| r.callsign))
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
/// replaced.  With `inp3`, an INP3 neighbor: its link is placed at
/// start and measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StaticRoute {
    pub(crate) neighbor: station::Id,
    pub(crate) port: port::Num,
    pub(crate) quality: Quality,
    pub(crate) inp3: bool,
}

impl StaticRoute {
    pub(crate) fn via(&self) -> Via<port::Num> {
        Via { id: self.neighbor, port: self.port }
    }
}

/// A static ROSE route: addresses whose first `mask` digits are the
/// prefix's are reached through `neighbor` on `port`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoseRoute {
    pub(crate) prefix: Address,
    pub(crate) mask: Mask,
    pub(crate) neighbor: station::Id,
    pub(crate) port: port::Num,
}

impl RoseRoute {
    pub(crate) fn via(&self) -> Via<port::Num> {
        Via { id: self.neighbor, port: self.port }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Routes {
    netrom: Vec<StaticRoute>,
    rose: Vec<RoseRoute>,
}

impl Routes {
    pub(crate) fn add_netrom(&mut self, route: StaticRoute) {
        match self.netrom.iter_mut().find(|r| r.via() == route.via()) {
            Some(held) => *held = route,
            None => self.netrom.push(route),
        }
    }

    pub(crate) fn remove_netrom(&mut self, via: Via<port::Num>) -> bool {
        let before = self.netrom.len();
        self.netrom.retain(|r| r.via() != via);
        self.netrom.len() != before
    }

    pub(crate) fn add_rose(&mut self, route: RoseRoute) {
        if !self.rose.contains(&route) {
            self.rose.push(route);
        }
    }

    pub(crate) fn remove_rose(&mut self, route: &RoseRoute) -> bool {
        let before = self.rose.len();
        self.rose.retain(|r| r != route);
        self.rose.len() != before
    }

    pub(crate) fn netrom(&self) -> &[StaticRoute] {
        &self.netrom
    }

    pub(crate) fn rose(&self) -> &[RoseRoute] {
        &self.rose
    }

    /// The route table the ROSE routes make, longest mask first.
    pub(crate) fn rose_table(&self) -> protocol::rose::route::Routes<Via<port::Num>> {
        let mut routes = protocol::rose::route::Routes::default();
        for route in &self.rose {
            routes.add(route.prefix, route.mask, route.via());
        }
        routes
    }
}

#[cfg(test)]
mod tests;
