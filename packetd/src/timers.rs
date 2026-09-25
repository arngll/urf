// SPDX-License-Identifier: MIT

//! The timers a thread keeps for many machines at once: by deadline,
//! with the way back from a timer to its deadline, so one can be
//! stopped or moved.  The router and ROSE each had a wheel of their
//! own (ukza-1nl.19).
//!
//! The link thread keeps its four in [`Deadlines`](crate::deadlines)
//! instead: a fixed set, a fixed order for two due at once, and a
//! pause that holds a due timer, none of which this store, ordered by
//! when each timer was set, has.  Neither is `tokio_util`'s
//! `DelayQueue`, since the threads that run them are synchronous
//! loops (ukza-ctw.4.4).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use protocol::timers::TimerChange;

/// Timers of kind `T`, each running at most once.
pub(crate) struct Timers<T> {
    /// Every running timer by when it is due; the sequence tells two
    /// due at once apart and fires them in the order they were set.
    by_deadline: BTreeMap<(Instant, u64), T>,
    /// The way back from a timer to its place above.
    of: BTreeMap<T, (Instant, u64)>,
    seq: u64,
}

impl<T> Default for Timers<T> {
    fn default() -> Self {
        Self {
            by_deadline: BTreeMap::new(),
            of: BTreeMap::new(),
            seq: 0,
        }
    }
}

impl<T: Copy + Ord> Timers<T> {
    /// Run `timer` until `at`; one already running is moved, not
    /// doubled.
    pub(crate) fn set(&mut self, timer: T, at: Instant) {
        self.cancel(timer);
        self.seq += 1;
        self.by_deadline.insert((at, self.seq), timer);
        self.of.insert(timer, (at, self.seq));
    }

    /// Stop `timer`, if it runs.
    pub(crate) fn cancel(&mut self, timer: T) {
        if let Some(key) = self.of.remove(&timer) {
            self.by_deadline.remove(&key);
        }
    }

    /// What a machine said of `timer`, if anything, from `now`.
    pub(crate) fn change(&mut self, timer: T, change: Option<TimerChange>, now: Instant) {
        match change {
            Some(TimerChange::Start(after)) => self.set(timer, now + after),
            Some(TimerChange::Stop) => self.cancel(timer),
            None => {}
        }
    }

    /// The earliest deadline, while any timer runs.
    pub(crate) fn next(&self) -> Option<Instant> {
        self.by_deadline.keys().next().map(|(at, _)| *at)
    }

    /// How long from `now` until the earliest deadline, while any
    /// timer runs; nothing at all once it has passed.
    pub(crate) fn until_next(&self, now: Instant) -> Option<Duration> {
        self.next().map(|at| at.saturating_duration_since(now))
    }

    /// The timers due by `now`, earliest first and no longer running.
    pub(crate) fn expired(&mut self, now: Instant) -> Vec<T> {
        let mut fired = Vec::new();
        while let Some((&key, &timer)) = self.by_deadline.iter().next() {
            if key.0 > now {
                break;
            }
            self.by_deadline.remove(&key);
            self.of.remove(&timer);
            fired.push(timer);
        }
        fired
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        debug_assert_eq!(self.by_deadline.len(), self.of.len());
        self.by_deadline.len()
    }
}

#[cfg(test)]
mod tests;
