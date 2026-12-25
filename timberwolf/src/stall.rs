// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

pub(crate) const STALL_LIMIT: Duration = Duration::from_secs(1);
pub(crate) const REOPEN_PAUSE: Duration = Duration::from_secs(2);
pub(crate) const REOPEN_LIMIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Next {
    Wait,
    ReportStall,
    Reopen,
    GiveUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Delivering,
    Stalled,
    Reopened { at: Instant },
}

pub(crate) struct Deliveries {
    last: Instant,
    state: State,
}

impl Deliveries {
    pub(crate) fn starting(now: Instant) -> Self {
        Self { last: now, state: State::Delivering }
    }

    pub(crate) fn silence(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last)
    }

    pub(crate) fn samples(&mut self, now: Instant) -> Option<Duration> {
        let silence = self.silence(now);
        let before = std::mem::replace(self, Self::starting(now));
        if before.state == State::Delivering { None } else { Some(silence) }
    }

    pub(crate) fn nothing(&mut self, now: Instant) -> Next {
        let silence = self.silence(now);
        match self.state {
            State::Delivering if silence > STALL_LIMIT => {
                self.state = State::Stalled;
                Next::ReportStall
            }
            State::Delivering => Next::Wait,
            State::Stalled => Next::Reopen,
            State::Reopened { at } if now.saturating_duration_since(at) < REOPEN_PAUSE => {
                Next::Wait
            }
            State::Reopened { .. } if silence >= REOPEN_LIMIT => Next::GiveUp,
            State::Reopened { .. } => Next::Reopen,
        }
    }

    pub(crate) fn reopened(&mut self, now: Instant) {
        self.state = State::Reopened { at: now };
    }
}

#[cfg(test)]
mod tests;
