// SPDX-License-Identifier: ISC

use urf::types::station;
use urf::wire::ax25::{Dial, Path};
use urf::wire::link::{Link, Medium, Mode};

use crate::port;
use crate::session::Session;
use crate::switch::{self, CallRefused};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Port {
    pub(crate) num: port::Num,
    pub(crate) callsign: Option<station::Id>,
    pub(crate) link: Link,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub(crate) id: station::Id,
    pub(crate) port: port::Num,
    pub(crate) via: Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route {
    Loopback,
    Port { port: port::Num, via: Path },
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
        dial: &Dial,
        answered_here: bool,
        ports: &[Port],
        neighbors: &[Neighbor],
    ) -> Result<Self, NotRouted> {
        let route = match &dial.port {
            Some(name) if *name == port::Name::local() => {
                if !dial.via.is_empty() {
                    return Err(NotRouted::NoRoute);
                }
                Self::Loopback
            }
            Some(name) => {
                let named = ports.iter().find(|port| port.link.port == *name);
                let port = named.ok_or(NotRouted::NoSuchPort)?.num;
                Self::Port { port, via: dial.via.clone() }
            }
            None if answered_here && dial.via.is_empty() => Self::Loopback,
            None => Self::configured(dial, neighbors)?
                .or_else(|| Self::from_source(dial, ports))
                .ok_or(NotRouted::NoRoute)?,
        };
        if route.offers(dial, ports) { Ok(route) } else { Err(NotRouted::ModeNotOffered) }
    }

    fn configured(dial: &Dial, neighbors: &[Neighbor]) -> Result<Option<Self>, NotRouted> {
        let Some(first) = dial.via.first() else {
            let known = neighbors.iter().filter(|known| known.id == dial.destination);
            let lowest = known.min_by_key(|known| known.port);
            return Ok(lowest.map(|known| Self::Port { port: known.port, via: known.via.clone() }));
        };
        let mut on = neighbors.iter().filter(|known| known.id == *first).map(|known| known.port);
        let Some(port) = on.next() else {
            return Ok(None);
        };
        if on.any(|other| other != port) {
            return Err(NotRouted::SeveralPorts);
        }
        Ok(Some(Self::Port { port, via: dial.via.clone() }))
    }

    fn from_source(dial: &Dial, ports: &[Port]) -> Option<Self> {
        let sources = ports.iter().filter(|port| port.callsign == Some(dial.source));
        let port = sources.map(|port| port.num).min()?;
        Some(Self::Port { port, via: dial.via.clone() })
    }

    fn offers(&self, dial: &Dial, ports: &[Port]) -> bool {
        let Some(mode) = dial.mode else {
            return true;
        };
        match self {
            Self::Loopback => false,
            Self::Port { port, .. } => ports
                .iter()
                .any(|known| known.num == *port && known.link.medium == Medium::Radio(Some(mode))),
        }
    }

    pub(crate) fn place(
        self,
        switch: &switch::Handle,
        dial: &Dial,
        mode: Option<Mode>,
    ) -> Result<Session, CallRefused> {
        match self {
            Self::Loopback => {
                let key = (dial.source, dial.destination);
                Ok(crate::loopback::serve(switch.listeners(), key, dial.options.clone()))
            }
            Self::Port { port, via } => {
                let key = (dial.destination, dial.source);
                switch.dial(port, key, via.to_vec(), mode, &dial.options)
            }
        }
    }
}

#[cfg(test)]
mod tests;
