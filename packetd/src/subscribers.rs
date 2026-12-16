// SPDX-License-Identifier: ISC

//! Who asked to hear something, and the giving of it without waiting.
//!
//! Datagrams and the monitor are published the same way: every
//! subscriber whose filter admits an item gets a copy, none is waited
//! on, and one that has fallen behind loses the item, as a receiver
//! that is not listening loses a frame on the air.  The loss is
//! counted.

use std::sync::Arc;

use crate::sync::{Mutex, MutexGuard, RwLock};

/// What a subscriber wants of what is published.
pub(crate) trait Wants<T> {
    /// Whether `item` is for this subscriber.
    fn wants(&self, item: &T) -> bool;
}

/// How many items a subscriber may fall behind by before it loses
/// one.
const QUEUE: usize = 64;

const LOSS_AND_ITEM: usize = 2;

/// One subscriber: what it asked for, and where to put it.
struct Subscriber<F, T> {
    filter: F,
    tx: tokio::sync::mpsc::Sender<Told<T>>,
    lost: Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Told<T> {
    Item(T),
    Lost(u64),
}

#[derive(Clone)]
struct Lost(Arc<Mutex<u64>>);

impl Lost {
    fn held(&self) -> MutexGuard<'_, u64> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn take(&self) -> Option<u64> {
        let count = std::mem::take(&mut *self.held());
        (count > 0).then_some(count)
    }
}

impl<F, T> Subscriber<F, T> {
    fn give(&self, item: T) -> bool {
        let mut lost = self.lost.held();
        if *lost > 0
            && self.tx.capacity() >= LOSS_AND_ITEM
            && self.tx.try_send(Told::Lost(*lost)).is_ok()
        {
            *lost = 0;
        }
        let given = *lost == 0 && self.tx.try_send(Told::Item(item)).is_ok();
        if !given {
            *lost += 1;
        }
        given
    }
}

pub(crate) struct Subscription<T> {
    rx: tokio::sync::mpsc::Receiver<Told<T>>,
    lost: Lost,
}

impl<T> Subscription<T> {
    pub(crate) fn try_recv(&mut self) -> Option<Told<T>> {
        self.rx.try_recv().ok().or_else(|| self.lost.take().map(Told::Lost))
    }

    pub(crate) async fn recv(&mut self) -> Option<Told<T>> {
        match self.try_recv() {
            Some(told) => Some(told),
            None => self.rx.recv().await,
        }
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
    pub(crate) fn subscribe(&self, filter: F) -> Subscription<T> {
        let (tx, rx) = tokio::sync::mpsc::channel(QUEUE);
        let lost = Lost(Arc::new(Mutex::new(0)));
        let mut table = self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.push(Subscriber { filter, tx, lost: lost.clone() });
        Subscription { rx, lost }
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
        for subscriber in table.iter() {
            if subscriber.tx.is_closed() {
                gone = true;
            } else if subscriber.filter.wants(item) && !subscriber.give(item.clone()) {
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
