// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::hash::Hash;
use std::time::Duration;

use tokio::time::Instant;

const FORGOTTEN_AFTER: Duration = Duration::from_secs(60 * 60);

#[derive(Debug)]
pub(crate) struct Table<K, V> {
    most: usize,
    entries: HashMap<K, Entry<V>>,
}

#[derive(Debug)]
struct Entry<V> {
    value: V,
    last: Instant,
}

impl<K: Copy + Eq + Hash, V: PartialEq> Table<K, V> {
    pub(crate) fn holding(most: usize) -> Self {
        Self { most, entries: HashMap::new() }
    }

    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|entry| &entry.value)
    }

    pub(crate) fn heard(&mut self, key: K, value: V, now: Instant) -> Option<K> {
        let mut forgotten = None;
        if !self.entries.contains_key(&key) && self.entries.len() >= self.most {
            forgotten =
                self.entries.iter().min_by_key(|(_, entry)| entry.last).map(|(key, _)| *key);
        }
        if let Some(oldest) = forgotten {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, Entry { value, last: now });
        forgotten
    }

    pub(crate) fn take(&mut self, key: &K) -> Option<V> {
        self.entries.remove(key).map(|entry| entry.value)
    }

    pub(crate) fn forget_silent(&mut self, now: Instant) -> Vec<K> {
        let silent = |last: Instant| now.duration_since(last) >= FORGOTTEN_AFTER;
        self.entries.extract_if(|_, entry| silent(entry.last)).map(|(key, _)| key).collect()
    }

    pub(crate) fn forget_value(&mut self, value: &V) {
        self.entries.retain(|_, entry| entry.value != *value);
    }
}

#[cfg(test)]
#[path = "heard/tests.rs"]
mod tests;
