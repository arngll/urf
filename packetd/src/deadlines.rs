// SPDX-License-Identifier: MIT

//! When each of a link's timers is due.
//!
//! AX.25 runs four timers and at most one of each, so a deadline is a
//! slot per [`TimerId`], not an entry in a map.  Starting a timer that
//! is running sets its deadline; it does not add a second one.  The
//! store this replaced kept every start as its own entry, so a
//! `Start(T1)` issued while T1 ran -- as sending a DISC with frames
//! outstanding does -- left the old deadline in place to fire a
//! spurious T1 first (ukza-1nl.2).
//!
//! [`Timers`](crate::timers) keeps the router's and ROSE's: any
//! number of them, two due at once fired in the order they were set.
//! The link's are these four, with the pause (`shift`, `held`) and
//! the order of [`TIMERS`] for a tie, so the two stores stay two
//! (ukza-ctw.4.4).

use std::time::{Duration, Instant};

use protocol::ax25::state::TimerId;

/// Every timer, in the order [`Deadlines`] keeps them and fires ties.
const TIMERS: [TimerId; 4] = [TimerId::T1, TimerId::T2, TimerId::T3, TimerId::Lifetime];

/// One deadline per timer, or none while it is not running.
#[derive(Debug, Default)]
pub(crate) struct Deadlines([Option<Instant>; 4]);

impl Deadlines {
    fn slot(id: TimerId) -> usize {
        id as usize
    }

    /// Run `id` until `at`, whether or not it was running.
    pub(crate) fn set(&mut self, id: TimerId, at: Instant) {
        self.0[Self::slot(id)] = Some(at);
    }

    /// Stop `id`, if it was running.
    pub(crate) fn cancel(&mut self, id: TimerId) {
        self.0[Self::slot(id)] = None;
    }

    /// Stop every timer.
    pub(crate) fn clear(&mut self) {
        self.0 = [None; 4];
    }

    /// When `id` is due, while it runs.
    pub(crate) fn at(&self, id: TimerId) -> Option<Instant> {
        self.0[Self::slot(id)]
    }

    /// Whether any timer runs.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    /// How many timers run.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.iter().flatten().count()
    }

    /// The earliest deadline, while any timer runs.
    pub(crate) fn next(&self) -> Option<Instant> {
        self.0.iter().flatten().min().copied()
    }

    /// How long from `now` until the earliest deadline, while any
    /// timer runs; nothing at all once it has passed.
    pub(crate) fn until_next(&self, now: Instant) -> Option<Duration> {
        self.next().map(|at| at.saturating_duration_since(now))
    }

    /// Push `id`'s deadline back by `by`, if it runs: a timer paused
    /// while the channel was busy resumes with the time it had left.
    pub(crate) fn shift(&mut self, id: TimerId, by: Duration) {
        if let Some(at) = &mut self.0[Self::slot(id)] {
            *at += by;
        }
    }

    /// The timers due by `now`, earliest first and no longer running
    /// -- except those in `held`, which stay due: a timer paused while
    /// the channel is busy is not consumed by the pause.
    ///
    /// Two due at the same instant fire in the order of [`TIMERS`],
    /// which is the order the store keeps them, so it is the same
    /// every time.
    pub(crate) fn expired(&mut self, now: Instant, held: &[TimerId]) -> Vec<TimerId> {
        let mut due: Vec<(Instant, TimerId)> = TIMERS
            .into_iter()
            .filter(|id| !held.contains(id))
            .filter_map(|id| self.at(id).filter(|at| *at <= now).map(|at| (at, id)))
            .collect();
        due.sort_by_key(|(at, _)| *at);
        for (_, id) in &due {
            self.cancel(*id);
        }
        due.into_iter().map(|(_, id)| id).collect()
    }
}

#[cfg(test)]
mod tests;
