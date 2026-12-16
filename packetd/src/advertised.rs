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

#[derive(Debug, Default)]
pub(crate) struct Advertised {
    held: Vec<(listener::Id, Advertisement)>,
}

impl Advertised {
    pub(crate) fn taken_by_another(&self, advertisement: &Advertisement) -> bool {
        self.held.iter().any(|(_, held)| {
            held.station != advertisement.station
                && held.aliases.iter().any(|(alias, _)| {
                    advertisement.aliases.iter().any(|(wanted, _)| wanted == alias)
                })
        })
    }

    fn quality(&self, station: station::Id, alias: Alias) -> Option<Quality> {
        let holding = self.held.iter().rev().filter(|(_, held)| held.station == station);
        let mut names = holding.flat_map(|(_, held)| &held.aliases);
        names.find(|(name, _)| *name == alias).map(|(_, quality)| *quality)
    }

    pub(crate) fn everything(&self, nodes: Option<Alias>) -> Vec<Change> {
        self.held.iter().flat_map(|(_, advertisement)| advertisement.changes(nodes)).collect()
    }

    pub(crate) fn hold(
        &mut self,
        listener: listener::Id,
        advertisement: Advertisement,
    ) -> Vec<Change> {
        let changes = advertisement.changes(None).collect();
        self.held.push((listener, advertisement));
        changes
    }

    pub(crate) fn release(&mut self, listener: listener::Id, nodes: Option<Alias>) -> Vec<Change> {
        let Some(at) = self.held.iter().position(|(held, _)| *held == listener) else {
            return Vec::new();
        };
        let (_, released) = self.held.remove(at);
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
