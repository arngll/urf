// SPDX-License-Identifier: MIT

//! APRS duplicate packet filter.
//!
//! Remembers (hash, timestamp) pairs for the packets heard in a
//! window, oldest first, to detect a packet heard again within it.

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Default duplicate detection window in seconds.
const DEFAULT_DUPE_WINDOW: u64 = 30;

/// Default buffer capacity.
const DEFAULT_CAPACITY: usize = 256;

pub struct DupeFilter {
    heard: VecDeque<(u64, u64)>,
    capacity: usize,
    window_secs: u64,
}

impl DupeFilter {
    pub fn new() -> Self {
        Self::with_config(DEFAULT_CAPACITY, DEFAULT_DUPE_WINDOW)
    }

    pub fn with_config(capacity: usize, window_secs: u64) -> Self {
        Self { heard: VecDeque::with_capacity(capacity), capacity, window_secs }
    }

    /// Check if a packet is a duplicate. If not, record it and return `false`.
    /// Returns `true` if duplicate.
    pub fn is_duplicate(&mut self, call: &str, payload: &[u8], now: u64) -> bool {
        self.expire(now);
        let hash = compute_hash(call, payload);
        if self.heard.iter().any(|&(h, _)| h == hash) {
            return true;
        }
        if self.heard.len() == self.capacity {
            self.heard.pop_front();
        }
        self.heard.push_back((hash, now));
        false
    }

    /// Remove entries older than the window. Called periodically.
    pub fn expire(&mut self, now: u64) {
        while let Some(&(_, ts)) = self.heard.front() {
            if now.saturating_sub(ts) > self.window_secs {
                self.heard.pop_front();
            } else {
                break;
            }
        }
    }
}

impl Default for DupeFilter {
    fn default() -> Self {
        Self::new()
    }
}

fn compute_hash(call: &str, payload: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    call.hash(&mut hasher);
    payload.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_is_a_duplicate_only_of_the_same_call_and_payload() {
        let mut f = DupeFilter::new();
        assert!(!f.is_duplicate("W1AW", b"same", 100));
        assert!(f.is_duplicate("W1AW", b"same", 110));
        assert!(!f.is_duplicate("W1AW", b"other", 111));
        assert!(!f.is_duplicate("W2XX", b"same", 112));
    }

    #[test]
    fn a_packet_heard_outside_the_window_is_new_again() {
        let mut f = DupeFilter::with_config(256, 30);
        assert!(!f.is_duplicate("W1AW", b"data", 100));
        assert!(f.is_duplicate("W1AW", b"data", 130));
        assert!(!f.is_duplicate("W1AW", b"data", 161));
    }

    #[test]
    fn expiring_forgets_the_old_and_keeps_the_rest() {
        let mut f = DupeFilter::with_config(256, 10);
        f.is_duplicate("A", b"1", 100);
        f.is_duplicate("B", b"2", 105);
        f.is_duplicate("C", b"3", 115);
        f.expire(116);
        assert!(!f.is_duplicate("A", b"1", 116));
        assert!(!f.is_duplicate("B", b"2", 116));
        assert!(f.is_duplicate("C", b"3", 116));
    }

    #[test]
    fn a_full_filter_forgets_the_oldest_packet() {
        let mut f = DupeFilter::with_config(4, 30);
        for i in 0..5 {
            assert!(!f.is_duplicate(&format!("C{i}"), b"x", 100 + i));
        }
        assert!(f.is_duplicate("C1", b"x", 106));
        assert!(!f.is_duplicate("C0", b"x", 106), "C0 was pushed out by C4");
    }
}
