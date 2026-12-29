// SPDX-License-Identifier: ISC

use std::collections::HashMap;

use urf::arngll::{HamAddr, Protocol};
use urf::station::{self, Pattern};
use urf::{netrom, rose};
use urf_protocol::ax25::Pid;

use super::Number;
use crate::port;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Lists {
    Nothing,
    Pid(u8),
}

impl Lists {
    pub(crate) fn pid(self) -> Option<Pid> {
        match self {
            Self::Nothing => None,
            Self::Pid(pid) => Some(Pid::from(pid)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Name {
    Ax25 { port: port::Num, station: Pattern, lists: Lists },
    Digipeater { port: port::Num, id: station::Id },
    Netrom(Pattern),
    Datagrams { node: station::Id, family: netrom::wire::ClientFamily },
    Rose { address: rose::Address, ax25: Option<station::Id>, identifier: Option<u8> },
    Arngll { port: port::Num, address: HamAddr, protocol: Option<Protocol> },
}

impl Name {
    fn with_any_ssid(self) -> Option<Self> {
        let any = |station: Pattern| Pattern { ssid: None, ..station };
        match self {
            Self::Ax25 { port, station, lists } => {
                Some(Self::Ax25 { port, station: any(station), lists })
            }
            Self::Netrom(station) => Some(Self::Netrom(any(station))),
            Self::Digipeater { .. }
            | Self::Datagrams { .. }
            | Self::Rose { .. }
            | Self::Arngll { .. } => None,
        }
    }

    fn listing_nothing(self) -> Option<Self> {
        match self {
            Self::Ax25 { port, station, lists: Lists::Pid(_) } => {
                Some(Self::Ax25 { port, station, lists: Lists::Nothing })
            }
            Self::Rose { address, ax25, identifier: Some(_) } => {
                Some(Self::Rose { address, ax25, identifier: None })
            }
            Self::Arngll { port, address, protocol: Some(_) } => {
                Some(Self::Arngll { port, address, protocol: None })
            }
            _ => None,
        }
    }

    fn in_turn(self) -> impl Iterator<Item = Self> {
        let rest = self.listing_nothing().map(|rest| [Some(rest), rest.with_any_ssid()]);
        [Some(self), self.with_any_ssid()].into_iter().chain(rest.into_iter().flatten()).flatten()
    }

    fn at_address_of(self, other: Self) -> bool {
        match (self, other) {
            (Self::Ax25 { port, station, .. }, Self::Ax25 { port: at, station: of, .. }) => {
                let any = Pattern { ssid: None, ..of };
                port == at && (station == of || station == any)
            }
            _ => self == other,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct InUse;

#[derive(Default)]
pub(crate) struct Names(HashMap<Name, (Number, usize)>);

impl Names {
    pub(crate) fn hold(&mut self, client: Number, names: &[Name]) -> Result<(), InUse> {
        if names.iter().any(|name| self.0.get(name).is_some_and(|(owner, _)| *owner != client)) {
            return Err(InUse);
        }
        for name in names {
            self.0.entry(*name).or_insert((client, 0)).1 += 1;
        }
        Ok(())
    }

    fn holder(&self, name: Name) -> Option<Number> {
        name.in_turn().find_map(|name| self.0.get(&name)).map(|(owner, _)| *owner)
    }

    pub(crate) fn free_for(&self, client: Number, name: Name) -> Result<(), InUse> {
        if self.holder(name).is_some_and(|owner| owner != client) { Err(InUse) } else { Ok(()) }
    }

    pub(crate) fn held_by(&self, client: Number, name: Name) -> bool {
        self.holder(name) == Some(client)
    }

    pub(crate) fn holds_any(&self, client: Number, name: Name) -> bool {
        self.held_by(client, name)
            || self.0.iter().any(|(held, (owner, _))| *owner == client && held.at_address_of(name))
    }

    pub(crate) fn release(&mut self, names: &[Name]) {
        for name in names {
            if let Some((_, endpoints)) = self.0.get_mut(name) {
                *endpoints -= 1;
                if *endpoints == 0 {
                    self.0.remove(name);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
