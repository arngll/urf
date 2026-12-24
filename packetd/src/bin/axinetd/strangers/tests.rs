// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use super::*;

const SECOND: Duration = Duration::from_secs(1);
const HOUR: Duration = Duration::from_secs(60 * 60);

fn at(last: u8) -> SocketAddr {
    (Ipv4Addr::new(192, 0, 2, last), 10093).into()
}

#[test]
fn a_stranger_is_forgotten_after_an_hour_in_which_nothing_arrived_from_it() {
    let start = Instant::now();
    let mut strangers = Strangers::default();
    assert_eq!(strangers.add(at(1), start), None);
    assert_eq!(strangers.add(at(2), start + SECOND), None);
    assert_eq!(strangers.forget_silent(start + HOUR - SECOND), []);
    assert_eq!(strangers.forget_silent(start + HOUR), [at(1)]);
    assert!(!strangers.arrived(at(1), start + HOUR));
    assert!(strangers.arrived(at(2), start + HOUR));
}

#[test]
fn what_arrives_from_a_stranger_starts_its_hour_again() {
    let start = Instant::now();
    let mut strangers = Strangers::default();
    strangers.add(at(1), start);
    assert!(strangers.arrived(at(1), start + HOUR - SECOND));
    assert_eq!(strangers.forget_silent(start + HOUR), []);
    assert_eq!(strangers.forget_silent(start + 2 * HOUR - SECOND), [at(1)]);
}

#[test]
fn an_address_and_another_port_of_it_are_two_strangers() {
    let start = Instant::now();
    let mut strangers = Strangers::default();
    strangers.add(at(1), start);
    assert!(!strangers.arrived((Ipv4Addr::new(192, 0, 2, 1), 10094).into(), start));
}

#[test]
fn the_sixty_fifth_stranger_takes_the_place_of_the_one_heard_least_recently() {
    let start = Instant::now();
    let mut strangers = Strangers::default();
    for n in 1..=64 {
        assert_eq!(strangers.add(at(n), start + u32::from(n) * SECOND), None);
    }
    assert!(strangers.arrived(at(1), start + 65 * SECOND));
    assert_eq!(strangers.add(at(65), start + 66 * SECOND), Some(at(2)));
    assert!(strangers.arrived(at(1), start + 67 * SECOND));
    assert!(!strangers.arrived(at(2), start + 67 * SECOND));
    assert!(strangers.arrived(at(65), start + 67 * SECOND));
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn the_strangers_kept_are_the_sixty_four_heard_last(
            heard in prop::collection::vec(any::<u8>(), 0..300),
        ) {
            let start = Instant::now();
            let mut strangers = Strangers::default();
            for (n, &last) in (0u32..).zip(&heard) {
                let now = start + n * SECOND;
                if !strangers.arrived(at(last), now) {
                    strangers.add(at(last), now);
                }
            }
            let mut latest: Vec<u8> = Vec::new();
            for &last in heard.iter().rev() {
                if !latest.contains(&last) {
                    latest.push(last);
                }
            }
            let end = start + 300 * SECOND;
            for (n, &last) in latest.iter().enumerate() {
                prop_assert_eq!(strangers.arrived(at(last), end), n < 64);
            }
        }
    }
}
