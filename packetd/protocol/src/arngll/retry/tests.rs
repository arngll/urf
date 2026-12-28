// SPDX-License-Identifier: ISC

use proptest::prelude::*;

use super::*;
use crate::tests::strategy;

fn tries(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

fn policy(ack_timeout_ms: u64, retries: u8) -> Policy {
    Policy { ack_timeout: Duration::from_millis(ack_timeout_ms), retries }
}

#[test]
fn a_send_acknowledged_at_once_took_one_try() {
    let first = Transmit::first(policy(3000, 3));
    assert_eq!(first.tries(), tries(1));
    let awaiting = first.sent();
    assert_eq!(awaiting.ack_timeout(), Duration::from_millis(3000));
    assert_eq!(awaiting.acknowledged(), tries(1));
}

#[test]
fn a_try_through_a_relay_waits_for_every_try_of_the_relays() {
    assert_eq!(policy(3000, 3).through_relay(), policy(18_000, 3));
    assert_eq!(policy(500, 0).through_relay(), policy(1500, 0));
}

#[test]
fn one_retry_sends_twice_and_then_gives_up() {
    let Expired::Again(again) = Transmit::first(policy(300, 1)).sent().expired() else {
        panic!("a second try");
    };
    assert_eq!(again.tries(), tries(2));
    assert_eq!(again.sent().ack_timeout(), Duration::from_millis(300));
    assert_eq!(again.sent().expired(), Expired::GaveUp { tries: tries(2) });
}

#[test]
fn three_retries_are_four_tries() {
    let mut transmit = Transmit::first(policy(3000, 3));
    for n in 2..=4 {
        let Expired::Again(again) = transmit.sent().expired() else {
            panic!("try {n}");
        };
        assert_eq!(again.tries(), tries(n));
        transmit = again;
    }
    assert_eq!(transmit.sent().expired(), Expired::GaveUp { tries: tries(4) });
}

#[test]
fn no_retries_give_up_after_the_first_try() {
    assert_eq!(
        Transmit::first(policy(3000, 0)).sent().expired(),
        Expired::GaveUp { tries: tries(1) }
    );
}

#[test]
fn an_acknowledgment_on_a_later_try_names_that_try() {
    let Expired::Again(again) = Transmit::first(policy(3000, 3)).sent().expired() else {
        panic!("a second try");
    };
    assert_eq!(again.sent().acknowledged(), tries(2));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn a_send_never_answered_makes_one_try_more_than_its_retries(retries in any::<u8>()) {
        let mut transmit = Transmit::first(policy(3000, retries));
        let mut sent = 1;
        let gave_up = loop {
            match transmit.sent().expired() {
                Expired::Again(again) => {
                    sent += 1;
                    prop_assert_eq!(again.tries().get(), sent);
                    transmit = again;
                }
                Expired::GaveUp { tries } => break tries,
            }
        };
        prop_assert_eq!(sent, u32::from(retries) + 1);
        prop_assert_eq!(gave_up.get(), sent);
    }
}
