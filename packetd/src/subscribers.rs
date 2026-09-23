// SPDX-License-Identifier: MIT

//! Who asked to hear something, and the giving of it without waiting.
//!
//! Datagrams and the monitor are published the same way: every
//! subscriber whose filter admits an item gets a copy, none is waited
//! on, and one that has fallen behind loses the item, as a receiver
//! that is not listening loses a frame on the air.  The loss is
//! counted.

use std::sync::{Arc, RwLock};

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
/// come and go.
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
    /// Subscribers that have gone are forgotten here.
    pub(crate) fn publish(&self, item: &T, dropped: &'static str) {
        let mut table = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.retain(|Subscriber { filter, tx }| {
            if tx.is_closed() {
                return false;
            }
            if filter.wants(item) && tx.try_send(item.clone()).is_err() {
                crate::metrics::record_frame_dropped(dropped);
            }
            true
        });
    }
}
