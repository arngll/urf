// SPDX-License-Identifier: ISC

use super::*;
use std::time::Duration;

impl<T: Copy + Ord> Timers<T> {
    fn len(&self) -> usize {
        debug_assert_eq!(self.by_deadline.len(), self.of.len());
        self.by_deadline.len()
    }

    fn all_due(&mut self, now: Instant) -> Vec<T> {
        std::iter::from_fn(|| self.take_due(now)).collect()
    }
}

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
fn the_earliest_deadline_is_the_first_timer_due() {
    let now = Instant::now();
    let mut timers = Timers::default();
    assert_eq!(timers.next(), None);
    timers.set(Timer::Broadcast, now + secs(9));
    timers.set(Timer::T1(1), now + secs(5));
    assert_eq!(timers.next(), Some(now + secs(5)));
}

#[test]
fn a_timers_deadline_is_known_while_it_runs() {
    let now = Instant::now();
    let mut timers = Timers::default();
    timers.set(Timer::T1(1), now + secs(5));
    timers.set(Timer::T1(2), now + secs(7));
    assert_eq!(timers.deadline(Timer::T1(1)), Some(now + secs(5)));
    timers.set(Timer::T1(1), now + secs(9));
    assert_eq!(timers.deadline(Timer::T1(1)), Some(now + secs(9)));
    assert_eq!(timers.deadline(Timer::T2(1)), None);
    timers.cancel(Timer::T1(1));
    assert_eq!(timers.deadline(Timer::T1(1)), None);
    assert_eq!(timers.all_due(now + secs(7)), vec![Timer::T1(2)]);
    assert_eq!(timers.deadline(Timer::T1(2)), None);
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
    assert_eq!(timers.all_due(now + secs(5)), vec![Timer::T1(1)]);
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
    assert_eq!(timers.all_due(now + secs(1)), vec![Timer::T2(2), Timer::T1(2)]);
    assert_eq!(timers.all_due(now + secs(1)), vec![], "fired, so no longer running");
}

#[test]
fn a_timer_stopped_or_moved_by_the_one_taken_before_it_is_not_taken() {
    let mut timers = Timers::default();
    let now = Instant::now();
    for timer in [Timer::Broadcast, Timer::T1(1), Timer::T2(1), Timer::T2(2)] {
        timers.set(timer, now);
    }
    assert_eq!(timers.take_due(now), Some(Timer::Broadcast));
    timers.set(Timer::T1(1), now + secs(3));
    timers.cancel(Timer::T2(1));
    assert_eq!(timers.take_due(now), Some(Timer::T2(2)));
    assert_eq!(timers.take_due(now), None);
    assert_eq!(timers.take_due(now + secs(3)), Some(Timer::T1(1)));
}

#[test]
fn stopping_a_timer_that_does_not_run_is_nothing() {
    let mut timers: Timers<Timer> = Timers::default();
    timers.cancel(Timer::Broadcast);
    timers.change(Timer::T1(3), Some(TimerChange::Stop), Instant::now());
    assert_eq!(timers.len(), 0);
}
