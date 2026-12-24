// SPDX-License-Identifier: ISC

use std::num::NonZeroUsize;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gathering {
    pub limit: NonZeroUsize,
    pub delay: Duration,
}

pub(super) struct Held {
    gathering: Option<Gathering>,
    data: BytesMut,
    due: Option<Instant>,
}

impl Held {
    pub(super) fn new(gathering: Option<Gathering>) -> Self {
        Self { gathering, data: BytesMut::new(), due: None }
    }

    pub(super) fn push(&mut self, read: &[u8]) {
        self.data.extend_from_slice(read);
        if self.due.is_none() {
            self.due = self.next_due();
        }
    }

    pub(super) fn ready(&mut self) -> Option<Bytes> {
        let Some(Gathering { limit, .. }) = self.gathering else {
            return self.rest();
        };
        if self.data.len() < limit.get() {
            return None;
        }
        let packet = self.data.split_to(limit.get()).freeze();
        self.due = self.next_due();
        Some(packet)
    }

    pub(super) fn rest(&mut self) -> Option<Bytes> {
        self.due = None;
        if self.data.is_empty() { None } else { Some(self.data.split().freeze()) }
    }

    pub(super) async fn delay_over(&self) {
        match self.due {
            Some(due) => tokio::time::sleep_until(due).await,
            None => std::future::pending().await,
        }
    }

    fn next_due(&self) -> Option<Instant> {
        if self.data.is_empty() {
            return None;
        }
        self.gathering.map(|gathering| Instant::now() + gathering.delay)
    }
}

#[cfg(test)]
mod tests;
