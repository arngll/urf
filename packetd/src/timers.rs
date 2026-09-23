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
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Timer {
        T1(u8),
        T2(u8),
        Broadcast,
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn the_time_until_the_earliest_timer_is_measured_from_now_and_never_negative() {
        let now = Instant::now();
        let mut timers = Timers::default();
        assert_eq!(timers.until_next(now), None);
        timers.set(Timer::T1(1), now + secs(5));
        timers.set(Timer::Broadcast, now + secs(9));
        assert_eq!(timers.until_next(now + secs(2)), Some(secs(3)));
        assert_eq!(timers.until_next(now + secs(7)), Some(Duration::ZERO));
    }

    #[test]
    fn timers_fire_in_deadline_order_and_one_set_again_is_moved_or_stopped() {
        let mut timers = Timers::default();
        let now = Instant::now();
        timers.set(Timer::Broadcast, now + secs(10));
        timers.set(Timer::T1(1), now + secs(3));
        timers.set(Timer::T2(1), now + secs(1));
        assert_eq!(timers.next(), Some(now + secs(1)));
        timers.set(Timer::T1(1), now + secs(2));
        assert_eq!(timers.len(), 3, "set again: moved, not doubled");
        timers.change(Timer::T2(1), Some(TimerChange::Stop), now);
        assert_eq!(timers.len(), 2);
        assert_eq!(timers.expired(now + secs(5)), vec![Timer::T1(1)]);
        assert_eq!(timers.next(), Some(now + secs(10)));
        timers.change(Timer::Broadcast, Some(TimerChange::Stop), now);
        assert_eq!(timers.next(), None);
        assert_eq!(timers.len(), 0);
    }

    #[test]
    fn two_due_at_once_fire_in_the_order_they_were_set() {
        let mut timers = Timers::default();
        let now = Instant::now();
        timers.change(Timer::T2(2), Some(TimerChange::Start(secs(1))), now);
        timers.change(Timer::T1(2), Some(TimerChange::Start(secs(1))), now);
        timers.change(Timer::Broadcast, None, now);
        assert_eq!(
            timers.expired(now + secs(1)),
            vec![Timer::T2(2), Timer::T1(2)]
        );
        assert_eq!(
            timers.expired(now + secs(1)),
            vec![],
            "fired, so no longer running"
        );
    }

    #[test]
    fn stopping_a_timer_that_does_not_run_is_nothing() {
        let mut timers: Timers<Timer> = Timers::default();
        timers.cancel(Timer::Broadcast);
        timers.change(Timer::T1(3), Some(TimerChange::Stop), Instant::now());
        assert_eq!(timers.len(), 0);
    }
}
