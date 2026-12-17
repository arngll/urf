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
    assert_eq!(clock.read(t0), Seen { detected: false, busy: ms(0) });

    clock.edge(true, t0 + ms(10));
    assert_eq!(clock.read(t0 + ms(25)), Seen { detected: true, busy: ms(15) });

    clock.edge(false, t0 + ms(30));
    assert_eq!(clock.read(t0 + ms(100)), Seen { detected: false, busy: ms(20) });

    clock.edge(true, t0 + ms(200));
    assert_eq!(clock.read(t0 + ms(205)), Seen { detected: true, busy: ms(25) });
}

#[test]
fn an_edge_said_twice_counts_from_the_first() {
    let t0 = Instant::now();
    let mut clock = Clock::default();
    clock.edge(true, t0 + ms(10));
    clock.edge(true, t0 + ms(20));
    clock.edge(false, t0 + ms(40));
    clock.edge(false, t0 + ms(50));
    assert_eq!(clock.read(t0 + ms(60)), Seen { detected: false, busy: ms(30) });
}

#[test]
fn a_look_dated_before_the_edge_counts_nothing_of_it() {
    let t0 = Instant::now();
    let mut clock = Clock::default();
    clock.edge(true, t0 + ms(10));
    assert_eq!(clock.read(t0), Seen { detected: true, busy: ms(0) });
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn busy_is_the_sum_of_the_times_carrier_was_up(
        spells in prop::collection::vec((0u64..10_000, 0u64..10_000), 0..20),
    ) {
        let t0 = Instant::now();
        let mut clock = Clock::default();
        let mut at = t0;
        for (clear, busy) in &spells {
            at += ms(*clear);
            clock.edge(true, at);
            at += ms(*busy);
            clock.edge(false, at);
        }
        let up = spells.iter().map(|(_, busy)| busy).sum();
        prop_assert_eq!(clock.read(at + ms(1)), Seen { detected: false, busy: ms(up) });
    }
}
