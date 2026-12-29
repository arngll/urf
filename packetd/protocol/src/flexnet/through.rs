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
        is_known: impl Fn(station::Id) -> bool,
    ) -> Option<Onward> {
        let mut kept = self.before.as_slice();
        while let Some((_, earlier)) = kept.split_last() {
            if !is_known(self.sender_after(earlier)) {
                break;
            }
            kept = earlier;
        }
        let repeated = [kept, &self.ours].concat();
        let ahead = [via, &self.ahead].concat();
        (repeated.len() + ahead.len() <= MAX_DIGIPEATERS).then_some(Onward { repeated, ahead })
    }

    pub fn goes_back_to(
        &self,
        onward: &Onward,
        neighbor_of: impl Fn(station::Id) -> Option<station::Id>,
    ) -> Option<station::Id> {
        let came_from = neighbor_of(self.sender_after(&self.before))?;
        let next = onward.ahead.first().copied().unwrap_or(self.destination);
        (neighbor_of(next) == Some(came_from)).then_some(came_from)
    }

    fn sender_after(&self, hops: &[station::Id]) -> station::Id {
        hops.last().copied().unwrap_or(self.source)
    }
}

#[cfg(test)]
mod tests;
