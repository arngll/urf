// SPDX-License-Identifier: ISC

use urf::ax25::codec::{MAX_DIGIPEATERS, Path};
use urf::flexnet::Addresses;
use urf::station;

pub const MAX_UI_INFO: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passing {
    source: station::Id,
    before: Vec<station::Id>,
    ours: Vec<station::Id>,
    ahead: Vec<station::Id>,
    destination: station::Id,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Onward {
    pub repeated: Vec<station::Id>,
    pub ahead: Vec<station::Id>,
}

impl Passing {
    pub fn new(path: &Path, node: Addresses) -> Option<Self> {
        let next = path.hops().position(|(_, repeated)| !repeated)?;
        let hops = path.digipeaters();
        let (before, rest) = hops.split_at(next);
        let ours = rest.iter().take_while(|hop| node.contains(**hop)).count();
        let (ours, ahead) = rest.split_at(ours);
        (!ours.is_empty()).then(|| Self {
            source: *path.src_id(),
            before: before.to_vec(),
            ours: ours.to_vec(),
            ahead: ahead.to_vec(),
            destination: *path.dst_id(),
        })
    }

    pub fn next_station(&self) -> station::Id {
        self.ahead.first().copied().unwrap_or(self.destination)
    }

    pub fn has_hops_ahead(&self) -> bool {
        !self.ahead.is_empty()
    }

    pub fn onward(
        &self,
        via: &[station::Id],
        knows_a_way_to: impl Fn(station::Id) -> bool,
    ) -> Option<Onward> {
        let senders = std::iter::once(&self.source).chain(&self.before);
        let kept = senders.zip(&self.before).filter(|(sender, _)| !knows_a_way_to(**sender));
        let repeated: Vec<_> = kept.map(|(_, hop)| hop).chain(&self.ours).copied().collect();
        let ahead = [via, &self.ahead].concat();
        (repeated.len() + ahead.len() <= MAX_DIGIPEATERS).then_some(Onward { repeated, ahead })
    }
}

#[cfg(test)]
mod tests;
