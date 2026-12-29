// SPDX-License-Identifier: ISC

use urf::ax25::wire::{ClientPid, Dial, Path};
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
    Port { port: port::Num, via: Path },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Way {
    pub(crate) port: port::Num,
    pub(crate) via: Path,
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
        Some(Self { port: lowest.at.port, via: lowest.via.clone() })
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
        Some(Self { port: at.port, via })
    }
}

impl From<Way> for Route {
    fn from(Way { port, via }: Way) -> Self {
        Self::Port { port, via }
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
        flexnet: Option<Reached>,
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
                Self::Port { port, via: dial.via.clone() }
            }
            None => {
                let known = match dial.via.first() {
                    Some(first) => Self::by_first_hop(*first, dial, neighbors)?,
                    None if answered_here => Some(Self::Loopback),
                    None => {
                        let usable = |reached: &Reached| {
                            ports.iter().any(|port| port.num == reached.neighbor().port)
                        };
                        let known = Way::known(dial.destination, neighbors, flexnet.filter(usable));
                        known.map(Self::from)
                    }
                };
                known
                    .or_else(|| Self::from_source(source, dial, ports))
                    .ok_or(NotRouted::NoRoute)?
            }
        };
        if route.offers(dial, ports) { Ok(route) } else { Err(NotRouted::ModeNotOffered) }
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
        Ok(Some(Self::Port { port, via: dial.via.clone() }))
    }

    fn from_source(source: station::Id, dial: &Dial, ports: &[Port]) -> Option<Self> {
        let sources = ports.iter().filter(|port| port.address == Some(source));
        let port = sources.map(|port| port.num).min()?;
        Some(Self::Port { port, via: dial.via.clone() })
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
            Self::Port { port, via } => {
                let key = LinkKey { port, remote: dial.destination, local: source };
                dial_port(switch, key, (&via, mode, dial), listed, if_linked)
            }
        }
    }
}

#[cfg(test)]
mod tests;

fn dial_port(
    switch: &switch::Handle,
    key: LinkKey,
    (via, mode, dial): (&Path, Option<Mode>, &Dial),
    listed: Option<ClientPid>,
    if_linked: IfLinked,
) -> Result<Session, CallRefused> {
    match listed {
        Some(pid) => switch.dial_under(key, via.to_vec(), mode, &dial.options, pid, if_linked),
        None => switch.dial(key, via.to_vec(), mode, &dial.options, if_linked),
    }
}
