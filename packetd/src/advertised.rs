// SPDX-License-Identifier: ISC

use urf::types::netrom::Alias;
use urf::types::netrom::routing::Quality;
use urf::types::station;

use crate::listener;
use crate::router;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Advertisement {
    pub(crate) station: station::Id,
    pub(crate) aliases: Vec<(Alias, Quality)>,
}

impl Advertisement {
    fn takes_one_of(&self, other: &Self) -> bool {
        let wanted = |(alias, _): &_| other.aliases.iter().any(|(wanted, _)| wanted == alias);
        self.station != other.station && self.aliases.iter().any(wanted)
    }

    fn names(&self, nodes: Option<Alias>) -> impl Iterator<Item = (Alias, Quality)> + '_ {
        self.aliases.iter().copied().filter(move |(alias, _)| Some(*alias) != nodes)
    }

    fn changes(&self, nodes: Option<Alias>) -> impl Iterator<Item = Change> + '_ {
        self.names(nodes).map(|(alias, quality)| Change::Advertise(self.station, alias, quality))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Advertise(station::Id, Alias, Quality),
    Withdraw(station::Id, Alias),
}

impl Change {
    pub(crate) fn tell(self, router: &router::Handle) {
        match self {
            Self::Advertise(station, alias, quality) => router.advertise(station, alias, quality),
            Self::Withdraw(station, alias) => router.withdraw(station, alias),
        }
    }
}

#[derive(Debug)]
struct Holder {
    listener: listener::Id,
    advertisement: Advertisement,
    listening: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Advertised {
    held: Vec<Holder>,
}

impl Advertised {
    pub(crate) fn taken_by_another(&self, advertisement: &Advertisement) -> bool {
        self.held.iter().any(|holder| holder.advertisement.takes_one_of(advertisement))
    }

    fn listening(&self) -> impl DoubleEndedIterator<Item = &Advertisement> {
        self.held.iter().filter(|holder| holder.listening).map(|holder| &holder.advertisement)
    }

    fn quality(&self, station: station::Id, alias: Alias) -> Option<Quality> {
        let holding = self.listening().rev().filter(|held| held.station == station);
        let mut names = holding.flat_map(|held| &held.aliases);
        names.find(|(name, _)| *name == alias).map(|(_, quality)| *quality)
    }

    pub(crate) fn everything(&self, nodes: Option<Alias>) -> Vec<Change> {
        self.listening().flat_map(|advertisement| advertisement.changes(nodes)).collect()
    }

    pub(crate) fn hold(&mut self, listener: listener::Id, advertisement: Advertisement) {
        self.held.push(Holder { listener, advertisement, listening: false });
    }

    fn take(&mut self, listener: listener::Id) -> Option<Holder> {
        let at = self.held.iter().position(|holder| holder.listener == listener)?;
        Some(self.held.remove(at))
    }

    pub(crate) fn listen(&mut self, listener: listener::Id, nodes: Option<Alias>) -> Vec<Change> {
        let Some(holder) = self.take(listener) else {
            return Vec::new();
        };
        let changes = holder.advertisement.changes(nodes).collect();
        self.held.push(Holder { listening: true, ..holder });
        changes
    }

    pub(crate) fn release(&mut self, listener: listener::Id, nodes: Option<Alias>) -> Vec<Change> {
        let Some(holder) = self.take(listener).filter(|holder| holder.listening) else {
            return Vec::new();
        };
        let released = holder.advertisement;
        let change = |(alias, _)| {
            let still = self.quality(released.station, alias);
            still.map_or(Change::Withdraw(released.station, alias), |quality| {
                Change::Advertise(released.station, alias, quality)
            })
        };
        released.names(nodes).map(change).collect()
    }
}

#[cfg(test)]
mod tests;
