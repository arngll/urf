// SPDX-License-Identifier: ISC

use urf::ax25::codec::MAX_DIGIPEATERS;
use urf::ax25::wire::{ClientPid, Dial, Path};
use urf::flexnet::Addresses;
use urf::packet::link::Mode;
use urf::station;

use crate::flexnet::Reached;
use crate::identity::Neighbor;
use crate::port;
use crate::session::Session;
use crate::switch::{self, CallRefused, IfLinked, LinkKey};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Port {
    pub(crate) num: port::Num,
    pub(crate) address: Option<station::Id>,
    pub(crate) described: urf::packet::link::Port,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route {
    Loopback,
    Port { port: port::Num, repeated: Option<station::Id>, via: Path },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ByFlexnet {
    pub(crate) node: Addresses,
    pub(crate) reached: Reached,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Way {
    pub(crate) port: port::Num,
    pub(crate) via: Path,
    pub(crate) by_flexnet: bool,
}

impl Way {
    pub(crate) fn known(
        destination: station::Id,
        neighbors: &[Neighbor],
        flexnet: Option<Reached>,
    ) -> Option<Self> {
        Self::configured(destination, neighbors).or_else(|| Self::by_flexnet(flexnet?, neighbors))
    }

    fn configured(destination: station::Id, neighbors: &[Neighbor]) -> Option<Self> {
        let known = neighbors.iter().filter(|known| known.at.id == destination);
        let lowest = known.min_by_key(|known| known.at.port)?;
        Some(Self { port: lowest.at.port, via: lowest.via.clone(), by_flexnet: false })
    }

    fn by_flexnet(reached: Reached, neighbors: &[Neighbor]) -> Option<Self> {
        let at = reached.neighbor();
        let digipeater = match reached {
            Reached::Directly(_) => None,
            Reached::Through(neighbor) => Some(neighbor.id),
        };
        let configured = neighbors.iter().find(|known| known.at == at);
        let way = configured.map_or(Path::DIRECT, |known| known.via.clone());
        let via = Path::new(way.iter().copied().chain(digipeater).collect()).ok()?;
        Some(Self { port: at.port, via, by_flexnet: true })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotRouted {
    NoRoute,
    NoSuchPort,
    ModeNotOffered,
    SeveralPorts,
}

impl Route {
    pub(crate) fn of(
        source: station::Id,
        dial: &Dial,
        answered_here: bool,
        ports: &[Port],
        neighbors: &[Neighbor],
        flexnet: Option<ByFlexnet>,
    ) -> Result<Self, NotRouted> {
        let route = match &dial.port {
            Some(name) if *name == port::Name::local() => {
                if !dial.via.is_empty() {
                    return Err(NotRouted::NoRoute);
                }
                Self::Loopback
            }
            Some(name) => {
                let named = ports.iter().find(|port| port.described.name == *name);
                let port = named.ok_or(NotRouted::NoSuchPort)?.num;
                Self::Port { port, repeated: None, via: dial.via.clone() }
            }
            None => {
                let known = match dial.via.first() {
                    Some(first) => Self::by_first_hop(*first, dial, neighbors)?,
                    None if answered_here => Some(Self::Loopback),
                    None => {
                        let usable = |by: &ByFlexnet| {
                            ports.iter().any(|port| port.num == by.reached.neighbor().port)
                        };
                        let flexnet = flexnet.filter(usable);
                        Self::known(source, dial.destination, neighbors, flexnet)
                    }
                };
                known
                    .or_else(|| Self::from_source(source, dial, ports))
                    .ok_or(NotRouted::NoRoute)?
            }
        };
        if route.offers(dial, ports) { Ok(route) } else { Err(NotRouted::ModeNotOffered) }
    }

    fn known(
        source: station::Id,
        destination: station::Id,
        neighbors: &[Neighbor],
        flexnet: Option<ByFlexnet>,
    ) -> Option<Self> {
        let reached = flexnet.map(|by| by.reached);
        let Way { port, via, by_flexnet } = Way::known(destination, neighbors, reached)?;
        let node = flexnet.map(|by| by.node).filter(|node| by_flexnet && !node.contains(source));
        let repeated = node.map(Addresses::lowest);
        let hops = via.len() + usize::from(repeated.is_some());
        (hops <= MAX_DIGIPEATERS).then_some(Self::Port { port, repeated, via })
    }

    fn by_first_hop(
        first: station::Id,
        dial: &Dial,
        neighbors: &[Neighbor],
    ) -> Result<Option<Self>, NotRouted> {
        let mut on =
            neighbors.iter().filter(|known| known.at.id == first).map(|known| known.at.port);
        let Some(port) = on.next() else {
            return Ok(None);
        };
        if on.any(|other| other != port) {
            return Err(NotRouted::SeveralPorts);
        }
        Ok(Some(Self::Port { port, repeated: None, via: dial.via.clone() }))
    }

    fn from_source(source: station::Id, dial: &Dial, ports: &[Port]) -> Option<Self> {
        let sources = ports.iter().filter(|port| port.address == Some(source));
        let port = sources.map(|port| port.num).min()?;
        Some(Self::Port { port, repeated: None, via: dial.via.clone() })
    }

    fn offers(&self, dial: &Dial, ports: &[Port]) -> bool {
        let Some(mode) = dial.mode else {
            return true;
        };
        match self {
            Self::Loopback => false,
            Self::Port { port, .. } => {
                ports.iter().any(|known| known.num == *port && known.described.offers.offers(mode))
            }
        }
    }

    pub(crate) fn place(
        self,
        switch: &switch::Handle,
        source: station::Id,
        dial: &Dial,
        mode: Option<Mode>,
        listed: Option<ClientPid>,
        if_linked: IfLinked,
    ) -> Result<Session, CallRefused> {
        match self {
            Self::Loopback => {
                let key = (source, dial.destination);
                Ok(crate::loopback::serve(switch.listeners(), key, dial.options.clone()))
            }
            Self::Port { port, repeated, via } => {
                let key = LinkKey { port, remote: dial.destination, local: source };
                let route = switch::Route::along(repeated.into_iter().collect(), via.to_vec());
                dial_port(switch, key, (route, mode, dial), listed, if_linked)
            }
        }
    }
}

#[cfg(test)]
mod tests;

fn dial_port(
    switch: &switch::Handle,
    key: LinkKey,
    (route, mode, dial): (switch::Route, Option<Mode>, &Dial),
    listed: Option<ClientPid>,
    if_linked: IfLinked,
) -> Result<Session, CallRefused> {
    match listed {
        Some(pid) => switch.dial_under(key, route, mode, &dial.options, pid, if_linked),
        None => switch.dial(key, route, mode, &dial.options, if_linked),
    }
}
