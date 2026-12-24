// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::time::Instant;

const FORGOTTEN_AFTER: Duration = Duration::from_secs(60 * 60);

const MOST_STRANGERS: usize = 64;

#[derive(Debug, Default)]
pub(crate) struct Strangers {
    last_heard: HashMap<SocketAddr, Instant>,
}

impl Strangers {
    pub(crate) fn arrived(&mut self, from: SocketAddr, now: Instant) -> bool {
        match self.last_heard.get_mut(&from) {
            Some(last) => {
                *last = now;
                true
            }
            None => false,
        }
    }

    pub(crate) fn add(&mut self, from: SocketAddr, now: Instant) -> Option<SocketAddr> {
        let mut forgotten = None;
        if self.last_heard.len() >= MOST_STRANGERS {
            forgotten = self.last_heard.iter().min_by_key(|(_, last)| **last).map(|(at, _)| *at);
        }
        if let Some(at) = forgotten {
            self.last_heard.remove(&at);
        }
        self.last_heard.insert(from, now);
        forgotten
    }

    pub(crate) fn forget_silent(&mut self, now: Instant) -> Vec<SocketAddr> {
        let silent = |last: &mut Instant| now.duration_since(*last) >= FORGOTTEN_AFTER;
        self.last_heard.extract_if(|_, last| silent(last)).map(|(at, _)| at).collect()
    }
}

#[cfg(test)]
#[path = "strangers/tests.rs"]
mod tests;
