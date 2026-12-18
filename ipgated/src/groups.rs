// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use urf::codec::igmp::Membership;

#[derive(Debug, Clone, Default)]
pub(crate) struct Groups(BTreeSet<Ipv4Addr>);

impl Groups {
    pub(crate) fn heard(&mut self, changes: &[Membership]) -> bool {
        changes.iter().fold(false, |changed, change| match *change {
            Membership::Join(group) => self.0.insert(group) || changed,
            Membership::Leave(group) => self.0.remove(&group) || changed,
        })
    }

    pub(crate) fn joined(&self) -> impl Iterator<Item = Ipv4Addr> + '_ {
        self.0.iter().copied()
    }
}

#[cfg(test)]
mod tests;
