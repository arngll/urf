// SPDX-License-Identifier: ISC

use super::*;

use Direction::{Input, Output};
use OutputState::{Closed, Open, Played};

const MS: Duration = Duration::from_millis(1);

fn stalled(start: Instant) -> Deliveries {
    let mut deliveries = Deliveries::starting(start);
    assert_eq!(deliveries.next(start + STALL_LIMIT + MS, Open), Next::Report(Input));
    deliveries
}

#[test]
fn a_card_is_stalled_once_it_has_delivered_nothing_for_longer_than_the_limit() {
    let start = Instant::now();
    let mut deliveries = Deliveries::starting(start);
    assert_eq!(deliveries.next(start + STALL_LIMIT, Open), Next::Wait);
    assert_eq!(deliveries.next(start + STALL_LIMIT + MS, Open), Next::Report(Input));
}

#[test]
fn the_limit_runs_from_the_last_samples() {
    let start = Instant::now();
    let mut deliveries = Deliveries::starting(start);
    deliveries.samples(start + STALL_LIMIT);
    assert_eq!(deliveries.next(start + 2 * STALL_LIMIT, Open), Next::Wait);
    assert_eq!(deliveries.next(start + 2 * STALL_LIMIT + MS, Open), Next::Report(Input));
}

#[test]
fn samples_that_come_late_but_within_the_limit_are_no_recovery() {
    let start = Instant::now();
    let mut deliveries = Deliveries::starting(start);
    assert_eq!(deliveries.next(start + STALL_LIMIT, Open), Next::Wait);
    deliveries.samples(start + 2 * STALL_LIMIT);
    assert_eq!(deliveries.next(start + 2 * STALL_LIMIT, Open), Next::Wait);
}

#[test]
fn a_stalled_card_is_reported_once_and_reopened_after_each_pause() {
    let start = Instant::now();
    let mut deliveries = stalled(start);
    let first = start + STALL_LIMIT + 2 * MS;
    assert_eq!(deliveries.next(first, Open), Next::Reopen);
    deliveries.reopened(first);
    assert_eq!(deliveries.next(first + REOPEN_PAUSE - MS, Open), Next::Wait);
    assert_eq!(deliveries.next(first + REOPEN_PAUSE, Open), Next::Reopen);
}

#[test]
fn a_recovery_is_told_once_with_how_long_the_card_was_silent() {
    let start = Instant::now();
    let mut deliveries = stalled(start);
    deliveries.reopened(start + 2 * STALL_LIMIT);
    let recovered = start + 3 * STALL_LIMIT;
    deliveries.samples(recovered);
    let outage = Outage { direction: Input, since: start };
    assert_eq!(deliveries.next(recovered, Open), Next::Recovered(outage));
    deliveries.samples(recovered + MS);
    assert_eq!(deliveries.next(recovered + MS, Open), Next::Wait);
    assert_eq!(deliveries.next(recovered + STALL_LIMIT, Open), Next::Wait);
}

#[test]
fn a_card_still_silent_at_the_reopen_limit_is_given_up() {
    let start = Instant::now();
    let mut deliveries = stalled(start);
    deliveries.reopened(start + REOPEN_LIMIT - REOPEN_PAUSE - MS);
    assert_eq!(deliveries.next(start + REOPEN_LIMIT - MS, Open), Next::Reopen);
    deliveries.reopened(start + REOPEN_LIMIT - REOPEN_PAUSE);
    assert_eq!(
        deliveries.next(start + REOPEN_LIMIT, Open),
        Next::GiveUp(Outage { direction: Input, since: start })
    );
}

#[test]
fn a_card_reopened_just_before_the_reopen_limit_has_its_whole_pause_to_deliver() {
    let start = Instant::now();
    let mut deliveries = stalled(start);
    let last = start + REOPEN_LIMIT - MS;
    deliveries.reopened(last);
    assert_eq!(deliveries.next(last + REOPEN_PAUSE - MS, Open), Next::Wait);
    assert_eq!(
        deliveries.next(last + REOPEN_PAUSE, Open),
        Next::GiveUp(Outage { direction: Input, since: start })
    );
}

fn output_stopped(at: Instant) -> Deliveries {
    let mut deliveries = Deliveries::starting(at);
    assert_eq!(deliveries.next(at, Closed), Next::Report(Output));
    assert_eq!(deliveries.next(at, Closed), Next::Reopen);
    deliveries.reopened(at);
    deliveries
}

fn heard(deliveries: &mut Deliveries, now: Instant, output: OutputState) -> Next {
    deliveries.samples(now);
    deliveries.next(now, output)
}

#[test]
fn a_card_whose_output_stopped_is_reopened_although_it_delivers_samples() {
    let start = Instant::now();
    let mut deliveries = Deliveries::starting(start);
    assert_eq!(heard(&mut deliveries, start + MS, Open), Next::Wait);
    assert_eq!(heard(&mut deliveries, start + 2 * MS, Closed), Next::Report(Output));
    assert_eq!(heard(&mut deliveries, start + 3 * MS, Closed), Next::Reopen);
}

#[test]
fn an_output_has_recovered_once_it_has_played_and_not_when_samples_come() {
    let start = Instant::now();
    let mut deliveries = output_stopped(start);
    assert_eq!(heard(&mut deliveries, start + REOPEN_PAUSE, Open), Next::Wait);
    let played = start + 2 * REOPEN_PAUSE;
    let outage = Outage { direction: Output, since: start };
    assert_eq!(heard(&mut deliveries, played, Played), Next::Recovered(outage));
    assert_eq!(heard(&mut deliveries, played + MS, Played), Next::Wait);
}

#[test]
fn an_output_that_stops_again_is_reopened_after_the_pause_and_not_reported_again() {
    let start = Instant::now();
    let mut deliveries = output_stopped(start);
    assert_eq!(heard(&mut deliveries, start + REOPEN_PAUSE - MS, Closed), Next::Wait);
    assert_eq!(heard(&mut deliveries, start + REOPEN_PAUSE, Closed), Next::Reopen);
}

#[test]
fn an_output_that_has_played_nothing_by_the_reopen_limit_is_given_up_when_it_stops_again() {
    let start = Instant::now();
    let mut deliveries = output_stopped(start);
    let outage = Outage { direction: Output, since: start };
    assert_eq!(heard(&mut deliveries, start + REOPEN_LIMIT - MS, Closed), Next::Reopen);
    deliveries.reopened(start + REOPEN_LIMIT - REOPEN_PAUSE);
    assert_eq!(heard(&mut deliveries, start + REOPEN_LIMIT, Open), Next::Wait);
    assert_eq!(heard(&mut deliveries, start + REOPEN_LIMIT, Closed), Next::GiveUp(outage));
}

#[test]
fn an_input_that_stops_before_the_reopened_output_has_played_has_a_whole_limit_of_its_own() {
    let start = Instant::now();
    let mut deliveries = output_stopped(start);
    let last = start + 2 * REOPEN_LIMIT;
    assert_eq!(heard(&mut deliveries, last, Open), Next::Wait);
    let stalled = last + STALL_LIMIT + MS;
    assert_eq!(deliveries.next(stalled, Open), Next::Report(Input));
    assert_eq!(deliveries.next(stalled, Open), Next::Reopen);
    deliveries.reopened(stalled);
    assert_eq!(deliveries.next(stalled + REOPEN_PAUSE, Closed), Next::Reopen);
}
