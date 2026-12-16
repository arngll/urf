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
    fn changes(&self, nodes: Option<Alias>) -> impl Iterator<Item = Change> + '_ {
        self.aliases.iter().filter_map(move |&(alias, quality)| {
            (Some(alias) != nodes).then_some(Change::Advertise(self.station, alias, quality))
        })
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

type Holder = (listener::Id, Advertisement);

fn latest(held: &[Holder], station: station::Id, nodes: Option<Alias>) -> Option<Vec<Change>> {
    let holding = held.iter().rev().filter(|(_, advertisement)| advertisement.station == station);
    holding
        .map(|(_, advertisement)| advertisement.changes(nodes).collect::<Vec<_>>())
        .find(|changes| !changes.is_empty())
}

#[derive(Debug, Default)]
pub(crate) struct Advertised {
    held: Vec<Holder>,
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
        let (earlier, later) = self.held.split_at(at);
        if latest(later, released.station, nodes).is_some() {
            return Vec::new();
        }
        latest(earlier, released.station, nodes)
            .unwrap_or_else(|| vec![Change::Withdraw(released.station)])
    }
}

#[cfg(test)]
mod tests;
