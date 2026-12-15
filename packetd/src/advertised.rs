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
    fn changes(&self) -> impl Iterator<Item = Change> + '_ {
        self.aliases.iter().map(|&(alias, quality)| Change::Advertise(self.station, alias, quality))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Advertise(station::Id, Alias, Quality),
    Withdraw(station::Id),
}

impl Change {
    pub(crate) fn tell(self, router: &router::Handle) {
        match self {
            Self::Advertise(station, alias, quality) => router.advertise(station, alias, quality),
            Self::Withdraw(station) => router.withdraw(station),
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

    pub(crate) fn everything(&self) -> Vec<Change> {
        self.held.iter().flat_map(|(_, advertisement)| advertisement.changes()).collect()
    }

    pub(crate) fn hold(
        &mut self,
        listener: listener::Id,
        advertisement: Advertisement,
    ) -> Vec<Change> {
        let changes = advertisement.changes().collect();
        self.held.push((listener, advertisement));
        changes
    }

    pub(crate) fn release(&mut self, listener: listener::Id) -> Vec<Change> {
        let Some(at) = self.held.iter().position(|(held, _)| *held == listener) else {
            return Vec::new();
        };
        let (_, released) = self.held.remove(at);
        let mut holders =
            self.held.iter().enumerate().filter(|(_, (_, a))| a.station == released.station);
        match holders.next_back() {
            None => vec![Change::Withdraw(released.station)],
            Some((latest, (_, still))) if latest < at => still.changes().collect(),
            Some(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests;
