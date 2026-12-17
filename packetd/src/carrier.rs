// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) detected: bool,
    pub(crate) busy: Duration,
}

#[derive(Debug, Default)]
pub(crate) struct Clock {
    past: Duration,
    up_since: Option<Instant>,
}

impl Clock {
    pub(crate) fn edge(&mut self, detected: bool, at: Instant) {
        match (detected, self.up_since) {
            (true, None) => self.up_since = Some(at),
            (false, Some(since)) => {
                self.past += at.saturating_duration_since(since);
                self.up_since = None;
            }
            (true, Some(_)) | (false, None) => {}
        }
    }

    pub(crate) fn read(&self, now: Instant) -> Seen {
        let current =
            self.up_since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        Seen { detected: self.up_since.is_some(), busy: self.past + current }
    }
}

#[cfg(test)]
mod tests;
