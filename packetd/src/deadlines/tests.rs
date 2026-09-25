// SPDX-License-Identifier: MIT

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
