// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn busy_is_the_time_carrier_has_been_up_so_far() {
    let t0 = Instant::now();
    let mut clock = Clock::default();
    assert_eq!(clock.read(t0), Seen { busy: false, total: ms(0) });

    clock.hear(Report::Carrier(true), t0 + ms(10));
    assert_eq!(clock.read(t0 + ms(25)), Seen { busy: true, total: ms(15) });

    clock.hear(Report::Carrier(false), t0 + ms(30));
    assert_eq!(clock.read(t0 + ms(100)), Seen { busy: false, total: ms(20) });

    clock.hear(Report::Carrier(true), t0 + ms(200));
    assert_eq!(clock.read(t0 + ms(205)), Seen { busy: true, total: ms(25) });
}

#[test]
fn an_edge_said_twice_counts_from_the_first() {
    let t0 = Instant::now();
    let mut clock = Clock::default();
    clock.hear(Report::Carrier(true), t0 + ms(10));
    clock.hear(Report::Carrier(true), t0 + ms(20));
    clock.hear(Report::Carrier(false), t0 + ms(40));
    clock.hear(Report::Carrier(false), t0 + ms(50));
    assert_eq!(clock.read(t0 + ms(60)), Seen { busy: false, total: ms(30) });
}

#[test]
fn a_look_dated_before_the_edge_counts_nothing_of_it() {
    let t0 = Instant::now();
    let mut clock = Clock::default();
    clock.hear(Report::Carrier(true), t0 + ms(10));
    assert_eq!(clock.read(t0), Seen { busy: true, total: ms(0) });
}

#[test]
fn a_time_with_both_carrier_and_a_frame_of_ours_unanswered_counts_once() {
    let t0 = Instant::now();
    let mut clock = Clock::default();
    clock.hear(Report::Sending(true), t0 + ms(10));
    clock.hear(Report::Carrier(true), t0 + ms(20));
    clock.hear(Report::Sending(false), t0 + ms(40));
    assert_eq!(clock.read(t0 + ms(45)), Seen { busy: true, total: ms(35) });
    clock.hear(Report::Carrier(false), t0 + ms(50));
    assert_eq!(clock.read(t0 + ms(100)), Seen { busy: false, total: ms(40) });
}

#[test]
fn the_time_a_frame_of_ours_is_held_for_a_masters_turn_counts_as_busy() {
    let t0 = Instant::now();
    let mut clock = Clock::default();
    assert!(!clock.hear(Report::Holding(true), t0 + ms(10)));
    assert!(!clock.hear(Report::Sending(true), t0 + ms(30)));
    assert!(!clock.hear(Report::Holding(false), t0 + ms(40)));
    assert!(clock.hear(Report::Sending(false), t0 + ms(70)));
    assert_eq!(clock.read(t0 + ms(100)), Seen { busy: false, total: ms(60) });
}

#[test]
fn the_channel_becomes_clear_when_the_last_reason_it_was_busy_goes() {
    let t0 = Instant::now();
    let mut clock = Clock::default();
    let cleared = [
        Report::Carrier(false),
        Report::Carrier(true),
        Report::Sending(true),
        Report::Carrier(false),
        Report::Sending(false),
        Report::Sending(false),
    ]
    .map(|report| clock.hear(report, t0));
    assert_eq!(cleared, [false, false, false, false, true, false]);
}

fn report() -> impl Strategy<Value = Report> {
    prop_oneof![
        any::<bool>().prop_map(Report::Carrier),
        any::<bool>().prop_map(Report::Sending),
        any::<bool>().prop_map(Report::Holding),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn the_channel_is_busy_while_there_is_carrier_or_a_frame_of_ours_unanswered_or_held(
        reports in prop::collection::vec((report(), 0u64..10_000), 0..40),
    ) {
        let mut at = Instant::now();
        let mut clock = Clock::default();
        let (mut carrier, mut sending, mut holding, mut total) = (false, false, false, 0);
        for (report, lasting) in reports {
            clock.hear(report, at);
            match report {
                Report::Carrier(now) => carrier = now,
                Report::Sending(now) => sending = now,
Report::Holding(now) => holding = now,
            }
            at += ms(lasting);
            let busy = carrier || sending || holding;
            total += if busy { lasting } else { 0 };
            prop_assert_eq!(
                clock.read(at),
                Seen { busy, total: ms(total) }
            );
        }
    }

    #[test]
    fn busy_is_the_sum_of_the_times_carrier_was_up(
        spells in prop::collection::vec((0u64..10_000, 0u64..10_000), 0..20),
    ) {
        let t0 = Instant::now();
        let mut clock = Clock::default();
        let mut at = t0;
        for (clear, busy) in &spells {
            at += ms(*clear);
            clock.hear(Report::Carrier(true), at);
            at += ms(*busy);
            clock.hear(Report::Carrier(false), at);
        }
        let up = spells.iter().map(|(_, busy)| busy).sum();
        prop_assert_eq!(clock.read(at + ms(1)), Seen { busy: false, total: ms(up) });
    }
}
