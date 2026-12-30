// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

const FORGOTTEN_AFTER: Duration = Duration::from_secs(60 * 60);

#[derive(Debug)]
pub struct Table<K, V> {
    most: usize,
    forgotten_after: Duration,
    entries: HashMap<K, Entry<V>>,
}

#[derive(Debug)]
struct Entry<V> {
    value: V,
    last: Instant,
}

impl<K: Copy + Eq + Hash, V: PartialEq> Table<K, V> {
    pub fn holding(most: usize) -> Self {
        Self { most, forgotten_after: FORGOTTEN_AFTER, entries: HashMap::new() }
    }

    #[must_use]
    pub fn forgetting_after(self, silence: Duration) -> Self {
        Self { forgotten_after: silence, ..self }
    }

    pub fn forget_after(&mut self, silence: Duration) {
        self.forgotten_after = silence;
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        self.entries.get(key).map(|entry| &entry.value)
    }

    pub fn heard(&mut self, key: K, value: V, now: Instant) -> Option<K> {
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

    pub fn replace(&mut self, key: &K, value: V) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.value = value;
        }
    }

    pub fn take(&mut self, key: &K) -> Option<V> {
        self.entries.remove(key).map(|entry| entry.value)
    }

    pub fn forget_silent(&mut self, now: Instant) -> Vec<K> {
        let forgotten_after = self.forgotten_after;
        let silent = |last: Instant| now.duration_since(last) >= forgotten_after;
        self.entries.extract_if(|_, entry| silent(entry.last)).map(|(key, _)| key).collect()
    }

    pub fn forget_value(&mut self, value: &V) {
        self.entries.retain(|_, entry| entry.value != *value);
    }
}

#[cfg(test)]
mod tests;
