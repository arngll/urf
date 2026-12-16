// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(crate) const HANDED_OVER: usize = 1;
pub(crate) const QUEUED: u8 = 8;
pub(crate) const WAITING: usize = QUEUED as usize - HANDED_OVER;

pub(crate) struct Opened<E> {
    pub(crate) events: mpsc::Sender<E>,
    pub(crate) replaced: CancellationToken,
}

enum Queued<E> {
    Kept(E),
    MayDrop(E),
    Dropped(u64),
}

pub(crate) struct Outbox<E> {
    queue: VecDeque<Queued<E>>,
    may_drop: usize,
    to: Option<Opened<E>>,
    dropped: fn(u64) -> E,
}

impl<E> Outbox<E> {
    pub(crate) fn new(dropped: fn(u64) -> E) -> Self {
        Self { queue: VecDeque::new(), may_drop: 0, to: None, dropped }
    }

    pub(crate) fn keep(&mut self, event: E) {
        if self.to.is_some() {
            self.queue.push_back(Queued::Kept(event));
        }
    }

    pub(crate) fn offer(&mut self, event: E) {
        if self.to.is_some() && self.may_drop < WAITING {
            self.may_drop += 1;
            self.queue.push_back(Queued::MayDrop(event));
        } else if let Some(Queued::Dropped(count)) = self.queue.back_mut() {
            *count += 1;
        } else {
            self.queue.push_back(Queued::Dropped(1));
        }
    }

    pub(crate) fn open(&mut self, to: Opened<E>) {
        self.gone();
        self.to = Some(to);
    }

    pub(crate) fn is_done(&self) -> bool {
        self.to.is_none() || self.queue.is_empty()
    }

    fn gone(&mut self) {
        if let Some(old) = self.to.take() {
            old.replaced.cancel();
        }
        self.may_drop = 0;
        let lost = self
            .queue
            .drain(..)
            .map(|queued| match queued {
                Queued::Kept(_) => 0,
                Queued::MayDrop(_) => 1,
                Queued::Dropped(count) => count,
            })
            .sum();
        if lost > 0 {
            self.queue.push_back(Queued::Dropped(lost));
        }
    }

    pub(crate) async fn send(&mut self) {
        let Some(to) = &self.to else {
            return std::future::pending().await;
        };
        if self.queue.is_empty() {
            to.events.closed().await;
            return self.gone();
        }
        let Ok(room) = to.events.reserve().await else {
            return self.gone();
        };
        match self.queue.pop_front() {
            Some(Queued::Kept(event)) => room.send(event),
            Some(Queued::MayDrop(event)) => {
                self.may_drop -= 1;
                room.send(event);
            }
            Some(Queued::Dropped(count)) => room.send((self.dropped)(count)),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests;
