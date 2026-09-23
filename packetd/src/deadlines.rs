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
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_time_until_the_earliest_timer_is_measured_from_now_and_never_negative() {
        let now = Instant::now();
        let mut deadlines = Deadlines::default();
        assert_eq!(deadlines.until_next(now), None);
        deadlines.set(TimerId::T1, now + ms(500));
        deadlines.set(TimerId::T3, now + ms(900));
        assert_eq!(deadlines.until_next(now + ms(200)), Some(ms(300)));
        assert_eq!(deadlines.until_next(now + ms(700)), Some(Duration::ZERO));
    }

    #[test]
    fn a_timer_started_again_has_the_new_deadline_and_no_other() {
        let now = Instant::now();
        let mut deadlines = Deadlines::default();
        deadlines.set(TimerId::T1, now + ms(100));
        deadlines.set(TimerId::T1, now + ms(300));
        assert_eq!(deadlines.len(), 1);
        assert_eq!(deadlines.at(TimerId::T1), Some(now + ms(300)));
        assert_eq!(deadlines.next(), Some(now + ms(300)));

        assert_eq!(
            deadlines.expired(now + ms(150), &[]),
            vec![],
            "the old deadline is gone"
        );
        assert_eq!(deadlines.expired(now + ms(300), &[]), vec![TimerId::T1]);
        assert!(deadlines.is_empty(), "fired, so no longer running");
    }

    #[test]
    fn what_is_due_fires_earliest_first_and_the_rest_keep_running() {
        let now = Instant::now();
        let mut deadlines = Deadlines::default();
        deadlines.set(TimerId::T3, now + ms(50));
        deadlines.set(TimerId::T1, now + ms(100));
        deadlines.set(TimerId::T2, now + ms(500));
        assert_eq!(deadlines.next(), Some(now + ms(50)));
        assert_eq!(
            deadlines.expired(now + ms(100), &[]),
            vec![TimerId::T3, TimerId::T1],
            "earliest first, whatever the timer"
        );
        assert_eq!(deadlines.len(), 1);
        assert_eq!(deadlines.at(TimerId::T2), Some(now + ms(500)));
    }

    #[test]
    fn two_due_at_once_fire_in_a_fixed_order() {
        let now = Instant::now();
        let mut deadlines = Deadlines::default();
        deadlines.set(TimerId::Lifetime, now);
        deadlines.set(TimerId::T1, now);
        assert_eq!(
            deadlines.expired(now, &[]),
            vec![TimerId::T1, TimerId::Lifetime]
        );
    }

    #[test]
    fn a_shifted_timer_keeps_the_time_it_had_left() {
        let now = Instant::now();
        let mut deadlines = Deadlines::default();
        deadlines.set(TimerId::T1, now + ms(100));
        deadlines.set(TimerId::T3, now + ms(100));
        deadlines.shift(TimerId::T1, ms(40));
        assert_eq!(deadlines.at(TimerId::T1), Some(now + ms(140)));
        assert_eq!(
            deadlines.at(TimerId::T3),
            Some(now + ms(100)),
            "only the one asked"
        );
        deadlines.shift(TimerId::T2, ms(40));
        assert_eq!(
            deadlines.at(TimerId::T2),
            None,
            "a timer not running is not started"
        );
    }

    #[test]
    fn a_held_timer_stays_due_while_the_others_fire() {
        let now = Instant::now();
        let mut deadlines = Deadlines::default();
        deadlines.set(TimerId::T1, now);
        deadlines.set(TimerId::T2, now);
        assert_eq!(deadlines.expired(now, &[TimerId::T1]), vec![TimerId::T2]);
        assert_eq!(deadlines.at(TimerId::T1), Some(now), "held, not consumed");
        assert_eq!(deadlines.expired(now, &[]), vec![TimerId::T1]);
    }

    #[test]
    fn canceling_and_clearing() {
        let now = Instant::now();
        let mut deadlines = Deadlines::default();
        deadlines.set(TimerId::T1, now);
        deadlines.set(TimerId::T2, now);
        deadlines.cancel(TimerId::T1);
        assert_eq!(deadlines.at(TimerId::T1), None);
        assert_eq!(deadlines.len(), 1);
        deadlines.cancel(TimerId::T1);
        deadlines.clear();
        assert!(deadlines.is_empty());
        assert_eq!(deadlines.next(), None);
    }
}
