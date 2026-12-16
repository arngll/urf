// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::marker::PhantomData;

use super::descriptor::{Descriptor, Names};
use super::{Number, Refused};

pub(crate) struct Shelf<D, T> {
    held: BTreeMap<Number, (Number, T)>,
    named: PhantomData<fn() -> D>,
}

impl<D, T> Default for Shelf<D, T> {
    fn default() -> Self {
        Self { held: BTreeMap::new(), named: PhantomData }
    }
}

impl<D: Descriptor, T> Shelf<D, T> {
    pub(crate) fn put(&mut self, names: Names, held: T) {
        self.held.insert(names.number, (names.owner, held));
    }

    pub(crate) fn get(&self, number: Number) -> Result<&T, Refused> {
        self.held.get(&number).map(|(_, held)| held).ok_or(Refused::Forgotten)
    }

    pub(crate) fn get_mut(&mut self, number: Number) -> Result<&mut T, Refused> {
        self.held.get_mut(&number).map(|(_, held)| held).ok_or(Refused::Forgotten)
    }

    pub(crate) fn take(&mut self, number: Number) -> Result<T, Refused> {
        self.held.remove(&number).map(|(_, held)| held).ok_or(Refused::Forgotten)
    }

    pub(crate) fn reap(&mut self, client: Number) {
        self.held.retain(|_, (owner, _)| *owner != client);
    }

    pub(crate) fn of(&self, client: Number) -> impl Iterator<Item = (Number, &T)> {
        self.all().filter(move |(names, _)| names.owner == client).map(|(n, held)| (n.number, held))
    }

    pub(crate) fn all(&self) -> impl Iterator<Item = (Names, &T)> {
        self.held
            .iter()
            .map(|(number, (owner, held))| (Names { number: *number, owner: *owner }, held))
    }
}

#[cfg(test)]
mod tests;
