// SPDX-License-Identifier: ISC

//! Who asked to hear something, and the giving of it without waiting.
//!
//! Datagrams and the monitor are published the same way: every
//! subscriber whose filter admits an item gets a copy, none is waited
//! on, and one that has fallen behind loses the item, as a receiver
//! that is not listening loses a frame on the air.  The loss is
//! counted.

use std::sync::Arc;

use crate::sync::{AtomicU64, RwLock};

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
    lost: Arc<AtomicU64>,
}

#[derive(Clone)]
pub(crate) struct Lost(Arc<AtomicU64>);

impl Lost {
    pub(crate) fn take(&self) -> u64 {
        self.0.swap(0, std::sync::atomic::Ordering::Relaxed)
    }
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
        self.subscribe_counting(filter).0
    }

    pub(crate) fn subscribe_counting(&self, filter: F) -> (tokio::sync::mpsc::Receiver<T>, Lost) {
        let (tx, rx) = tokio::sync::mpsc::channel(QUEUE);
        let lost = Arc::new(AtomicU64::new(0));
        let mut table = self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.push(Subscriber { filter, tx, lost: Arc::clone(&lost) });
        (rx, Lost(lost))
    }

    /// Whether anyone is subscribed at all, so a publisher can skip
    /// the work of describing what nobody wants.
    pub(crate) fn any(&self) -> bool {
        !self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty()
    }

    /// Hand `item` to every subscriber that wants it, waiting on none.
    /// Subscribers that have gone are forgotten here, which is the
    /// one time publishing writes the table.
    pub(crate) fn publish(&self, item: &T, dropped: &'static str) {
        let table = self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut gone = false;
        for Subscriber { filter, tx, lost } in table.iter() {
            if tx.is_closed() {
                gone = true;
            } else if filter.wants(item) && tx.try_send(item.clone()).is_err() {
                lost.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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

/// The wall clock, in milliseconds since the epoch, as the session
/// interface reports time.
pub(crate) fn now_unix_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
