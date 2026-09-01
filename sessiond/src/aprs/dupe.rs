// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS duplicate packet filter.
//!
//! Uses a circular buffer of (hash, timestamp) entries to detect
//! duplicate packets within a configurable time window.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Default duplicate detection window in seconds.
const DEFAULT_DUPE_WINDOW: u64 = 30;

/// Default buffer capacity.
const DEFAULT_CAPACITY: usize = 256;

/// Circular-buffer duplicate filter.
pub struct DupeFilter {
    entries: Vec<(u64, u64)>, // (hash, timestamp)
    head: usize,
    len: usize,
    window_secs: u64,
}

impl DupeFilter {
    pub fn new() -> Self {
        Self::with_config(DEFAULT_CAPACITY, DEFAULT_DUPE_WINDOW)
    }

    pub fn with_config(capacity: usize, window_secs: u64) -> Self {
        Self { entries: vec![(0, 0); capacity], head: 0, len: 0, window_secs }
    }

    /// Check if a packet is a duplicate. If not, record it and return `false`.
    /// Returns `true` if duplicate.
    pub fn is_duplicate(&mut self, call: &str, payload: &[u8], now: u64) -> bool {
        let hash = compute_hash(call, payload);

        // Check existing entries
        let capacity = self.entries.len();
        for i in 0..self.len {
            let idx = (self.head + capacity - 1 - i) % capacity;
            let (h, ts) = self.entries[idx];
            if now.saturating_sub(ts) > self.window_secs {
                break; // Older entries are all expired
            }
            if h == hash {
                return true;
            }
        }

        // Not a duplicate — insert
        self.entries[self.head] = (hash, now);
        self.head = (self.head + 1) % capacity;
        if self.len < capacity {
            self.len += 1;
        }

        false
    }

    /// Remove entries older than the window. Called periodically.
    pub fn expire(&mut self, now: u64) {
        let capacity = self.entries.len();
        while self.len > 0 {
            let oldest_idx = (self.head + capacity - self.len) % capacity;
            if now.saturating_sub(self.entries[oldest_idx].1) > self.window_secs {
                self.len -= 1;
            } else {
                break;
            }
        }
    }

    pub fn count(&self) -> usize {
        self.len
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
    fn test_not_duplicate() {
        let mut f = DupeFilter::new();
        assert!(!f.is_duplicate("W1AW", b"payload1", 100));
        assert!(!f.is_duplicate("W1AW", b"payload2", 101));
        assert!(!f.is_duplicate("W2XX", b"payload1", 102));
    }

    #[test]
    fn test_duplicate_detected() {
        let mut f = DupeFilter::new();
        assert!(!f.is_duplicate("W1AW", b"same", 100));
        assert!(f.is_duplicate("W1AW", b"same", 110));
    }

    #[test]
    fn test_expired_not_duplicate() {
        let mut f = DupeFilter::with_config(256, 30);
        assert!(!f.is_duplicate("W1AW", b"data", 100));
        // After window expires
        assert!(!f.is_duplicate("W1AW", b"data", 200));
    }

    #[test]
    fn test_expire_cleanup() {
        let mut f = DupeFilter::with_config(256, 10);
        f.is_duplicate("A", b"1", 100);
        f.is_duplicate("B", b"2", 105);
        f.is_duplicate("C", b"3", 115);
        f.expire(116);
        // A (t=100) should be expired (116-100=16 > 10)
        // B (t=105) should be expired (116-105=11 > 10)
        // C (t=115) should remain
        assert_eq!(f.count(), 1);
    }

    #[test]
    fn test_circular_wrap() {
        let mut f = DupeFilter::with_config(4, 30);
        for i in 0..10 {
            let call = format!("C{}", i);
            f.is_duplicate(&call, b"x", 100 + i);
        }
        // Buffer wraps; should have 4 entries max
        assert_eq!(f.count(), 4);
    }

    #[test]
    fn test_different_call_same_payload() {
        let mut f = DupeFilter::new();
        assert!(!f.is_duplicate("W1AW", b"hello", 100));
        assert!(!f.is_duplicate("W2XX", b"hello", 101));
    }

    #[test]
    fn test_same_call_different_payload() {
        let mut f = DupeFilter::new();
        assert!(!f.is_duplicate("W1AW", b"aaa", 100));
        assert!(!f.is_duplicate("W1AW", b"bbb", 101));
    }
}
