// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use urf::types::station;

use crate::chat::message::Topic;
use crate::chat::types::{LinkId, Preferences, User, UserId, Via};

pub(crate) type Key = (station::Id, station::Id);

#[derive(Debug, Default)]
pub(crate) struct Roster {
    users: BTreeMap<Key, User>,
    topics: BTreeMap<Topic, Subscribers>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Subscribers {
    pub local: BTreeSet<UserId>,
    pub links: BTreeMap<LinkId, NonZeroUsize>,
}

impl Subscribers {
    fn subscribe(&mut self, via: Via) {
        match via {
            Via::Local(user) => {
                self.local.insert(user);
            }
            Via::Link(link) => {
                self.links
                    .entry(link)
                    .and_modify(|n| *n = n.saturating_add(1))
                    .or_insert(NonZeroUsize::MIN);
            }
        }
    }

    fn unsubscribe(&mut self, via: Via) {
        match via {
            Via::Local(user) => {
                self.local.remove(&user);
            }
            Via::Link(link) => {
                if let Some(n) = self.links.remove(&link)
                    && let Some(fewer) = NonZeroUsize::new(n.get() - 1)
                {
                    self.links.insert(link, fewer);
                }
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.local.len() + self.links.values().map(|n| n.get()).sum::<usize>()
    }

    fn is_empty(&self) -> bool {
        self.local.is_empty() && self.links.is_empty()
    }
}

impl Roster {
    pub(crate) fn get(&self, key: &Key) -> Option<&User> {
        self.users.get(key)
    }

    pub(crate) fn contains_key(&self, key: &Key) -> bool {
        self.users.contains_key(key)
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &User> {
        self.users.values()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&Key, &User)> {
        self.users.iter()
    }

    pub(crate) fn subscribers(&self, topic: &Topic) -> Option<&Subscribers> {
        self.topics.get(topic)
    }

    pub(crate) fn topics(&self) -> impl Iterator<Item = (&Topic, &Subscribers)> {
        self.topics.iter()
    }

    pub(crate) fn insert(&mut self, key: Key, user: User) -> Option<User> {
        let older = self.remove(&key);
        self.subscribe(&user);
        self.users.insert(key, user);
        older
    }

    pub(crate) fn remove(&mut self, key: &Key) -> Option<User> {
        let user = self.users.remove(key)?;
        self.unsubscribe(&user);
        Some(user)
    }

    pub(crate) fn edit<R>(&mut self, key: &Key, f: impl FnOnce(&mut User) -> R) -> Option<R> {
        let mut user = self.remove(key)?;
        let edited = f(&mut user);
        self.insert(*key, user);
        Some(edited)
    }

    pub(crate) fn retopic(&mut self, key: &Key, topic: Topic) -> Option<Topic> {
        if self.users.get(key)?.topic == topic {
            return None;
        }
        self.edit(key, |user| std::mem::replace(&mut user.topic, topic))
    }

    pub(crate) fn prefs_mut(&mut self, key: &Key) -> Option<&mut Preferences> {
        self.users.get_mut(key).map(|user| &mut user.prefs)
    }

    pub(crate) fn rename(&mut self, key: &Key, name: &str, qth: &str) -> bool {
        let Some(user) = self.users.get_mut(key) else { return false };
        let changed = user.name != name || user.qth != qth;
        name.clone_into(&mut user.name);
        qth.clone_into(&mut user.qth);
        changed
    }

    pub(crate) fn forget(&mut self, link: LinkId) -> Vec<User> {
        let gone: Vec<Key> = self
            .users
            .iter()
            .filter(|(_, user)| user.via == Via::Link(link))
            .map(|(key, _)| *key)
            .collect();
        gone.iter().filter_map(|key| self.remove(key)).collect()
    }

    fn subscribe(&mut self, user: &User) {
        self.topics.entry(user.topic.clone()).or_default().subscribe(user.via);
    }

    fn unsubscribe(&mut self, user: &User) {
        let Some(subscribers) = self.topics.get_mut(&user.topic) else { return };
        subscribers.unsubscribe(user.via);
        if subscribers.is_empty() {
            self.topics.remove(&user.topic);
        }
    }
}

#[cfg(test)]
mod tests;
