// SPDX-License-Identifier: ISC

use futures_util::FutureExt;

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
        assert_eq!(keeping_up.try_recv(), Some(Told::Item(item)));
    }
    let heard: Vec<Told<u32>> = std::iter::from_fn(|| behind.try_recv()).collect();
    let kept = (0..QUEUE as u32).map(Told::Item);
    assert_eq!(heard, kept.chain([Told::Lost(1)]).collect::<Vec<_>>());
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
fn a_loss_is_told_where_it_happened_once_there_is_room_for_what_follows_it() {
    let full = QUEUE as u32;
    let subscribers: Subscribers<Everything, u32> = Subscribers::default();
    let mut behind = subscribers.subscribe(Everything);
    for item in 0..full + 2 {
        subscribers.publish(&item, "test");
    }
    assert_eq!(behind.try_recv(), Some(Told::Item(0)));
    subscribers.publish(&(full + 2), "test");
    assert_eq!(behind.try_recv(), Some(Told::Item(1)));
    subscribers.publish(&(full + 3), "test");
    let rest: Vec<Told<u32>> = std::iter::from_fn(|| behind.try_recv()).collect();
    let kept = (2..full).map(Told::Item);
    let after = [Told::Lost(3), Told::Item(full + 3)];
    assert_eq!(rest, kept.chain(after).collect::<Vec<_>>());
}

#[test]
fn a_loss_with_nothing_after_it_is_told_when_the_queue_is_empty() {
    let subscribers: Subscribers<Everything, u32> = Subscribers::default();
    let mut behind = subscribers.subscribe(Everything);
    for item in 0..QUEUE as u32 + 3 {
        subscribers.publish(&item, "test");
    }
    for item in 0..QUEUE as u32 {
        assert_eq!(behind.recv().now_or_never(), Some(Some(Told::Item(item))));
    }
    assert_eq!(behind.recv().now_or_never(), Some(Some(Told::Lost(3))));
    subscribers.publish(&7, "test");
    assert_eq!(behind.recv().now_or_never(), Some(Some(Told::Item(7))));
    drop(subscribers);
    assert_eq!(behind.recv().now_or_never(), Some(None));
}
