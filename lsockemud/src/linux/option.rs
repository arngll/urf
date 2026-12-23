// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

pub(crate) trait Named: Copy {
    type Name: Copy + Ord;

    fn name(self) -> Self::Name;
    fn default_of(name: Self::Name) -> Self;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Options<O: Named>(BTreeMap<O::Name, O>);

impl<O: Named> Options<O> {
    pub(crate) fn set(&mut self, option: O) {
        self.0.insert(option.name(), option);
    }

    pub(crate) fn get(&self, name: O::Name) -> O {
        self.0.get(&name).copied().unwrap_or_else(|| O::default_of(name))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = O> {
        self.0.values().copied()
    }
}

impl<O: Named> Default for Options<O> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}
