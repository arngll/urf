// SPDX-License-Identifier: ISC

use super::*;

const MS: Duration = Duration::from_millis(1);

fn stalled(start: Instant) -> Deliveries {
    let mut deliveries = Deliveries::starting(start);
    assert_eq!(deliveries.nothing(start + STALL_LIMIT + MS), Next::ReportStall);
    deliveries
}

#[test]
fn a_card_is_stalled_once_it_has_delivered_nothing_for_longer_than_the_limit() {
    let start = Instant::now();
    let mut deliveries = Deliveries::starting(start);
    assert_eq!(deliveries.nothing(start + STALL_LIMIT), Next::Wait);
    assert_eq!(deliveries.nothing(start + STALL_LIMIT + MS), Next::ReportStall);
}

#[test]
fn the_limit_runs_from_the_last_samples() {
    let start = Instant::now();
    let mut deliveries = Deliveries::starting(start);
    assert_eq!(deliveries.samples(start + STALL_LIMIT), None);
    assert_eq!(deliveries.nothing(start + 2 * STALL_LIMIT), Next::Wait);
    assert_eq!(deliveries.nothing(start + 2 * STALL_LIMIT + MS), Next::ReportStall);
}

#[test]
fn samples_that_come_late_but_within_the_limit_are_no_recovery() {
    let start = Instant::now();
    let mut deliveries = Deliveries::starting(start);
    assert_eq!(deliveries.nothing(start + STALL_LIMIT), Next::Wait);
    assert_eq!(deliveries.samples(start + 2 * STALL_LIMIT), None);
}

#[test]
fn a_stalled_card_is_reported_once_and_reopened_after_each_pause() {
    let start = Instant::now();
    let mut deliveries = stalled(start);
    let first = start + STALL_LIMIT + 2 * MS;
    assert_eq!(deliveries.nothing(first), Next::Reopen);
    deliveries.reopened(first);
    assert_eq!(deliveries.nothing(first + REOPEN_PAUSE - MS), Next::Wait);
    assert_eq!(deliveries.nothing(first + REOPEN_PAUSE), Next::Reopen);
}

#[test]
fn a_recovery_is_told_once_with_how_long_the_card_was_silent() {
    let start = Instant::now();
    let mut deliveries = stalled(start);
    deliveries.reopened(start + 2 * STALL_LIMIT);
    let recovered = start + 3 * STALL_LIMIT;
    assert_eq!(deliveries.samples(recovered), Some(3 * STALL_LIMIT));
    assert_eq!(deliveries.samples(recovered + MS), None);
    assert_eq!(deliveries.nothing(recovered + STALL_LIMIT), Next::Wait);
}

#[test]
fn a_card_still_silent_at_the_reopen_limit_is_given_up() {
    let start = Instant::now();
    let mut deliveries = stalled(start);
    deliveries.reopened(start + REOPEN_LIMIT - REOPEN_PAUSE - MS);
    assert_eq!(deliveries.nothing(start + REOPEN_LIMIT - MS), Next::Reopen);
    deliveries.reopened(start + REOPEN_LIMIT - REOPEN_PAUSE);
    assert_eq!(deliveries.nothing(start + REOPEN_LIMIT), Next::GiveUp);
}

#[test]
fn a_card_reopened_just_before_the_reopen_limit_has_its_whole_pause_to_deliver() {
    let start = Instant::now();
    let mut deliveries = stalled(start);
    let last = start + REOPEN_LIMIT - MS;
    deliveries.reopened(last);
    assert_eq!(deliveries.nothing(last + REOPEN_PAUSE - MS), Next::Wait);
    assert_eq!(deliveries.nothing(last + REOPEN_PAUSE), Next::GiveUp);
}
