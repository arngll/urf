// SPDX-License-Identifier: MIT

//! Who asked to hear something, and the giving of it without waiting.
//!
//! Datagrams and the monitor are published the same way: every
//! subscriber whose filter admits an item gets a copy, none is waited
//! on, and one that has fallen behind loses the item, as a receiver
//! that is not listening loses a frame on the air.  The loss is
//! counted.

use std::sync::Arc;

use crate::sync::RwLock;

/// What a subscriber wants of what is published.
pub(crate) trait Wants<T> {
    /// Whether `item` is for this subscriber.
    fn wants(&self, item: &T) -> bool;
}

/// How many items a subscriber may fall behind by before it loses
/// one.
const QUEUE: usize = 64;

/// One subscriber: what it asked for, and where to put it.
struct Subscriber<F, T> {
    filter: F,
    tx: tokio::sync::mpsc::Sender<T>,
}

/// Everyone who asked.
///
/// Shared by the threads that publish and the session server, which
/// subscribes; read on every item and written only as subscribers
/// come and go, so publishers do not serialize on each other.
pub(crate) struct Subscribers<F, T>(Arc<RwLock<Vec<Subscriber<F, T>>>>);

impl<F, T> Clone for Subscribers<F, T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<F, T> Default for Subscribers<F, T> {
    fn default() -> Self {
        Self(Arc::new(RwLock::new(Vec::new())))
    }
}

impl<F: Wants<T>, T: Clone> Subscribers<F, T> {
    /// Receive what `filter` admits, until the receiver is dropped.
    pub(crate) fn subscribe(&self, filter: F) -> tokio::sync::mpsc::Receiver<T> {
        let (tx, rx) = tokio::sync::mpsc::channel(QUEUE);
        let mut table = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.push(Subscriber { filter, tx });
        rx
    }

    /// Whether anyone is subscribed at all, so a publisher can skip
    /// the work of describing what nobody wants.
    pub(crate) fn any(&self) -> bool {
        !self
            .0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    /// Hand `item` to every subscriber that wants it, waiting on none.
    /// Subscribers that have gone are forgotten here, which is the
    /// one time publishing writes the table.
    pub(crate) fn publish(&self, item: &T, dropped: &'static str) {
        let table = self
            .0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut gone = false;
        for Subscriber { filter, tx } in table.iter() {
            if tx.is_closed() {
                gone = true;
            } else if filter.wants(item) && tx.try_send(item.clone()).is_err() {
                crate::metrics::record_frame_dropped(dropped);
            }
        }
        drop(table);
        if gone {
            self.0
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|subscriber| !subscriber.tx.is_closed());
        }
    }
}

#[cfg(all(test, ukza_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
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
}
