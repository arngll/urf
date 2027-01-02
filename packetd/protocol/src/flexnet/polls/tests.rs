// SPDX-License-Identifier: ISC

use urf::station::testing::id;

use super::*;

fn poll(source: &str, destination: &str, port: u8) -> Poll<u8> {
    Poll { source: id(source), destination: id(destination), port }
}

#[test]
fn a_poll_is_taken_once_for_each_time_it_was_sent_on() {
    let w1aw = poll("W1AW", "HB9AJ-4", 1);
    let mut polls = Polls::default();
    assert!(!polls.take(Ticks(0), &w1aw));
    polls.remember(Ticks(0), w1aw);
    polls.remember(Ticks(10), w1aw);
    assert!(polls.take(Ticks(20), &w1aw));
    assert!(polls.take(Ticks(20), &w1aw));
    assert!(!polls.take(Ticks(20), &w1aw));
}

#[test]
fn a_poll_is_taken_only_by_its_own_stations_and_port() {
    let w1aw = poll("W1AW", "HB9AJ-4", 1);
    let mut polls = Polls::default();
    polls.remember(Ticks(0), w1aw);
    assert!(!polls.take(Ticks(1), &poll("W1AW-1", "HB9AJ-4", 1)));
    assert!(!polls.take(Ticks(1), &poll("W1AW", "HB9AJ", 1)));
    assert!(!polls.take(Ticks(1), &poll("W1AW", "HB9AJ-4", 2)));
    assert!(!polls.take(Ticks(1), &poll("HB9AJ-4", "W1AW", 1)));
    assert!(polls.take(Ticks(1), &w1aw));
}

#[test]
fn a_poll_is_forgotten_300_ticks_after_it_was_sent_on() {
    let (w1aw, n7lem) = (poll("W1AW", "HB9AJ-4", 1), poll("N7LEM", "HB9AJ-4", 1));
    let mut polls = Polls::default();
    polls.remember(Ticks(100), w1aw);
    polls.remember(Ticks(101), n7lem);
    assert!(!polls.take(Ticks(400), &w1aw));
    assert!(polls.take(Ticks(400), &n7lem));
}

#[test]
fn a_65th_poll_is_remembered_only_once_an_earlier_one_was_taken_or_forgotten() {
    let (first, other) = (poll("W1AW", "HB9AJ-4", 1), poll("N7LEM", "HB9AJ-4", 1));
    let mut polls = Polls::default();
    polls.remember(Ticks(0), first);
    for _ in 1..64 {
        polls.remember(Ticks(1), first);
    }
    polls.remember(Ticks(2), other);
    assert!(!polls.take(Ticks(2), &other));

    assert!(polls.take(Ticks(3), &first));
    polls.remember(Ticks(3), other);
    assert!(polls.take(Ticks(3), &other));

    polls.remember(Ticks(4), first);
    polls.remember(Ticks(300), other);
    assert!(!polls.take(Ticks(300), &other));
    polls.remember(Ticks(301), other);
    assert!(polls.take(Ticks(301), &other));
}
