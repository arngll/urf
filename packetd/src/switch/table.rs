// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use super::{Holding, LinkEntry, LinkKey};

pub(super) enum Entry {
    Held(Holding),
    Link(LinkEntry),
    AwaitsCall(LinkEntry),
}

impl Entry {
    fn link(&self) -> Option<&LinkEntry> {
        match self {
            Self::Held(holding) => holding.link.as_ref(),
            Self::Link(link) | Self::AwaitsCall(link) => Some(link),
        }
    }

    fn link_mut(&mut self) -> Option<&mut LinkEntry> {
        match self {
            Self::Held(holding) => holding.link.as_mut(),
            Self::Link(link) | Self::AwaitsCall(link) => Some(link),
        }
    }
}

#[derive(Default)]
pub(super) struct Table(BTreeMap<LinkKey, Entry>);

impl Table {
    pub(super) fn get(&self, key: &LinkKey) -> Option<&Entry> {
        self.0.get(key)
    }

    pub(super) fn insert(&mut self, key: LinkKey, entry: Entry) {
        match (self.0.get_mut(&key), entry) {
            (Some(Entry::Held(holding)), Entry::AwaitsCall(link)) => holding.link = Some(link),
            (_, entry) => {
                self.0.insert(key, entry);
            }
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn link(&self, key: &LinkKey) -> Option<&LinkEntry> {
        self.0.get(key)?.link()
    }

    pub(super) fn link_mut(&mut self, key: &LinkKey) -> Option<&mut LinkEntry> {
        self.0.get_mut(key)?.link_mut()
    }

    pub(super) fn links(&self) -> impl Iterator<Item = (&LinkKey, &LinkEntry)> {
        self.0.iter().filter_map(|(key, entry)| Some((key, entry.link()?)))
    }

    pub(super) fn held(&self, key: &LinkKey) -> Option<&Holding> {
        match self.0.get(key)? {
            Entry::Held(holding) => Some(holding),
            Entry::Link(_) | Entry::AwaitsCall(_) => None,
        }
    }

    pub(super) fn all_held_mut(&mut self) -> impl Iterator<Item = &mut Holding> {
        self.0.values_mut().filter_map(|entry| match entry {
            Entry::Held(holding) => Some(holding),
            Entry::Link(_) | Entry::AwaitsCall(_) => None,
        })
    }

    pub(super) fn answered(&mut self, key: &LinkKey, serial: u64) -> Option<Holding> {
        if self.held(key)?.serial != serial {
            return None;
        }
        self.unhold(key, Entry::Link)
    }

    pub(super) fn abandoned(&mut self, key: &LinkKey) -> Option<Holding> {
        self.unhold(key, Entry::AwaitsCall)
    }

    fn unhold(&mut self, key: &LinkKey, link_becomes: fn(LinkEntry) -> Entry) -> Option<Holding> {
        self.held(key)?;
        let Some(Entry::Held(holding)) = self.0.remove(key) else {
            return None;
        };
        if let Some(link) = &holding.link {
            self.0.insert(*key, link_becomes(link.clone()));
        }
        Some(holding)
    }

    pub(super) fn remove_link(&mut self, key: &LinkKey) {
        match self.0.get_mut(key) {
            Some(Entry::Held(holding)) => holding.link = None,
            Some(Entry::Link(_) | Entry::AwaitsCall(_)) => {
                self.0.remove(key);
            }
            None => {}
        }
    }

    pub(super) fn clear_links(&mut self) -> usize {
        let count = self.links().count();
        self.0.retain(|_, entry| match entry {
            Entry::Held(holding) => {
                holding.link = None;
                true
            }
            Entry::Link(_) | Entry::AwaitsCall(_) => false,
        });
        count
    }
}
