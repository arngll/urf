// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Report {
    Carrier(bool),
    Sending(bool),
    Holding(bool),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) busy: bool,
    pub(crate) total: Duration,
}

impl Seen {
    pub(crate) fn added_since(self, before: Self) -> Duration {
        self.total.saturating_sub(before.total)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Clock {
    carrier: bool,
    sending: bool,
    holding: bool,
    past: Duration,
    busy_since: Option<Instant>,
}

impl Clock {
    pub(crate) fn hear(&mut self, report: Report, at: Instant) -> bool {
        match report {
            Report::Carrier(detected) => self.carrier = detected,
            Report::Sending(sending) => self.sending = sending,
            Report::Holding(holding) => self.holding = holding,
        }
        match (self.carrier || self.sending || self.holding, self.busy_since) {
            (true, None) => self.busy_since = Some(at),
            (false, Some(since)) => {
                self.past += at.saturating_duration_since(since);
                self.busy_since = None;
                return true;
            }
            (true, Some(_)) | (false, None) => {}
        }
        false
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.busy_since.is_some()
    }

    pub(crate) fn read(&self, now: Instant) -> Seen {
        let current =
            self.busy_since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        Seen { busy: self.is_busy(), total: self.past + current }
    }
}

#[cfg(test)]
mod tests;
