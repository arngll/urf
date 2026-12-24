// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) limit: usize,
    pub(crate) cap: usize,
    pub(crate) period: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("fell behind")]
pub(crate) struct Overrun;

struct Held<T> {
    waiting: VecDeque<T>,
    over_since: Option<Instant>,
    overrun: bool,
    told: bool,
    closed: bool,
}

struct Shared<T> {
    held: Mutex<Held<T>>,
    limits: Limits,
    notify: Notify,
}

impl<T> Shared<T> {
    fn held(&self) -> MutexGuard<'_, Held<T>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct Writer<T>(Arc<Shared<T>>);

pub(crate) struct Reader<T>(Arc<Shared<T>>);

pub(crate) fn backlog<T>(limits: Limits) -> (Writer<T>, Reader<T>) {
    let held = Held {
        waiting: VecDeque::new(),
        over_since: None,
        overrun: false,
        told: false,
        closed: false,
    };
    let shared = Arc::new(Shared { held: Mutex::new(held), limits, notify: Notify::new() });
    (Writer(shared.clone()), Reader(shared))
}

impl<T> Writer<T> {
    pub(crate) fn push(&self, item: T) -> Result<(), Overrun> {
        let mut held = self.0.held();
        if held.overrun {
            return Err(Overrun);
        }
        held.waiting.push_back(item);
        if held.waiting.len() >= self.0.limits.limit {
            held.over_since.get_or_insert_with(Instant::now);
        }
        drop(held);
        self.0.notify.notify_one();
        self.check()
    }

    pub(crate) fn check(&self) -> Result<(), Overrun> {
        let mut held = self.0.held();
        let stayed = held.over_since.is_some_and(|since| since.elapsed() > self.0.limits.period);
        if held.overrun || stayed || held.waiting.len() >= self.0.limits.cap {
            held.overrun = true;
            held.waiting.clear();
            drop(held);
            self.0.notify.notify_one();
            return Err(Overrun);
        }
        Ok(())
    }
}

impl<T> Drop for Writer<T> {
    fn drop(&mut self) {
        self.0.held().closed = true;
        self.0.notify.notify_one();
    }
}

impl<T> Reader<T> {
    fn take(&self) -> Option<Option<Result<T, Overrun>>> {
        let mut held = self.0.held();
        if held.overrun {
            let first = !std::mem::replace(&mut held.told, true);
            return Some(first.then_some(Err(Overrun)));
        }
        if let Some(item) = held.waiting.pop_front() {
            if held.waiting.len() < self.0.limits.limit {
                held.over_since = None;
            }
            return Some(Some(Ok(item)));
        }
        held.closed.then_some(None)
    }

    #[cfg(test)]
    pub(crate) fn try_recv(&mut self) -> Option<Result<T, Overrun>> {
        self.take().flatten()
    }

    pub(crate) async fn recv(&mut self) -> Option<Result<T, Overrun>> {
        loop {
            let notified = self.0.notify.notified();
            if let Some(next) = self.take() {
                return next;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits { limit: 2, cap: 4, period: Duration::from_secs(10) };

    #[tokio::test(start_paused = true)]
    async fn a_reader_keeping_up_takes_everything_in_order() {
        let (writer, mut reader) = backlog(LIMITS);
        for n in 0..3 {
            assert_eq!(writer.push(n), Ok(()));
            assert_eq!(reader.recv().await, Some(Ok(n)));
        }
        drop(writer);
        assert_eq!(reader.recv().await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_reader_held_at_its_limit_past_the_period_is_overrun_and_told_once() {
        let (writer, mut reader) = backlog(LIMITS);
        assert_eq!(writer.push(1), Ok(()));
        assert_eq!(writer.push(2), Ok(()));
        tokio::time::advance(Duration::from_secs(10)).await;
        assert_eq!(writer.check(), Ok(()));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(writer.check(), Err(Overrun));
        assert_eq!(writer.push(3), Err(Overrun));
        assert_eq!(reader.recv().await, Some(Err(Overrun)));
        assert_eq!(reader.recv().await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_reader_that_catches_up_below_its_limit_starts_the_period_over() {
        let (writer, mut reader) = backlog(LIMITS);
        assert_eq!(writer.push(1), Ok(()));
        assert_eq!(writer.push(2), Ok(()));
        tokio::time::advance(Duration::from_secs(8)).await;
        assert_eq!(reader.recv().await, Some(Ok(1)));
        assert_eq!(writer.push(3), Ok(()));
        tokio::time::advance(Duration::from_secs(8)).await;
        assert_eq!(writer.check(), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_reader_reaching_its_cap_is_overrun_at_once() {
        let (writer, mut reader) = backlog(LIMITS);
        for n in 0..3 {
            assert_eq!(writer.push(n), Ok(()));
        }
        assert_eq!(writer.push(3), Err(Overrun));
        assert_eq!(reader.recv().await, Some(Err(Overrun)));
    }
}
