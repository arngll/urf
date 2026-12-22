// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use urf::types::rose::{Address, DIGITS, Prefix};

use super::state::Workarounds;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table(BTreeMap<Prefix, Workarounds>);

impl Table {
    pub fn workarounds_for(&self, address: &Address) -> Workarounds {
        let mut longest_first = (0..=DIGITS as u32).rev();
        longest_first
            .find_map(|digits| self.0.get(&address.prefix(digits)))
            .copied()
            .unwrap_or(Workarounds::empty())
    }
}

impl FromIterator<(Prefix, Workarounds)> for Table {
    fn from_iter<T: IntoIterator<Item = (Prefix, Workarounds)>>(entries: T) -> Self {
        Self(entries.into_iter().collect())
    }
}

#[cfg(test)]
mod tests;
