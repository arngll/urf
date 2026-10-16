// SPDX-License-Identifier: ISC

use super::*;

struct Everything;

impl Wants<u32> for Everything {
    fn wants(&self, _: &u32) -> bool {
        true
    }
}

#[test]
fn a_subscriber_that_fell_behind_loses_the_item_and_the_others_do_not() {
    let subscribers: Subscribers<Everything, u32> = Subscribers::default();
    let mut behind = subscribers.subscribe(Everything);
    let mut keeping_up = subscribers.subscribe(Everything);
    for item in 0..=QUEUE as u32 {
        subscribers.publish(&item, "test");
        assert_eq!(keeping_up.try_recv().ok(), Some(item));
    }
    let heard: Vec<u32> = std::iter::from_fn(|| behind.try_recv().ok()).collect();
    assert_eq!(heard, (0..QUEUE as u32).collect::<Vec<_>>());
}

#[test]
fn a_subscriber_that_went_away_is_forgotten_by_the_next_publish() {
    let subscribers: Subscribers<Everything, u32> = Subscribers::default();
    let gone = subscribers.subscribe(Everything);
    let _here = subscribers.subscribe(Everything);
    drop(gone);
    assert_eq!(subscribers.0.read().unwrap().len(), 2, "not yet noticed");
    subscribers.publish(&1, "test");
    assert_eq!(subscribers.0.read().unwrap().len(), 1);
}

#[test]
fn a_subscriber_that_counts_is_told_how_many_it_lost_once() {
    let subscribers: Subscribers<Everything, u32> = Subscribers::default();
    let (mut behind, lost) = subscribers.subscribe_counting(Everything);
    for item in 0..(QUEUE as u32 + 3) {
        subscribers.publish(&item, "test");
    }
    assert_eq!(lost.take(), 3);
    assert_eq!(lost.take(), 0);
    assert_eq!(behind.try_recv().ok(), Some(0));
}
