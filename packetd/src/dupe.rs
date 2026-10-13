// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use bytes::Bytes;
use urf::types::station;

use crate::sync::Mutex;

const WINDOW: Duration = Duration::from_secs(30);

const REMEMBERED: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Key {
    pub(crate) src: station::Id,
    pub(crate) dst: station::Id,
    pub(crate) info: Bytes,
}

pub(crate) struct Repeated(Mutex<VecDeque<(Instant, Key)>>);

impl Repeated {
    pub(crate) fn new() -> Self {
        Self(Mutex::new(VecDeque::new()))
    }

    pub(crate) fn first(&self, key: Key, now: Instant) -> bool {
        let mut repeated = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        repeated.retain(|(at, _)| now.saturating_duration_since(*at) < WINDOW);
        if repeated.iter().any(|(_, seen)| *seen == key) {
            return false;
        }
        if repeated.len() == REMEMBERED {
            repeated.pop_front();
        }
        repeated.push_back((now, key));
        true
    }
}
