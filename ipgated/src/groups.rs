// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;

use urf::types::ip::Membership;

#[derive(Debug, Clone)]
pub(crate) struct Groups<A>(BTreeSet<A>);

impl<A> Default for Groups<A> {
    fn default() -> Self {
        Self(BTreeSet::new())
    }
}

impl<A: Ord + Copy> Groups<A> {
    pub(crate) fn heard(&mut self, changes: &[Membership<A>]) -> bool {
        changes.iter().fold(false, |changed, change| match *change {
            Membership::Join(group) => self.0.insert(group) || changed,
            Membership::Leave(group) => self.0.remove(&group) || changed,
        })
    }

    pub(crate) fn joined(&self) -> impl Iterator<Item = A> + '_ {
        self.0.iter().copied()
    }
}

#[cfg(test)]
mod tests;
