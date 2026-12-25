// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

pub(crate) const STALL_LIMIT: Duration = Duration::from_secs(1);
pub(crate) const REOPEN_PAUSE: Duration = Duration::from_secs(2);
pub(crate) const REOPEN_LIMIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Input,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputState {
    Closed,
    Open,
    Played,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Outage {
    pub(crate) direction: Direction,
    pub(crate) since: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Next {
    Wait,
    Report(Direction),
    Reopen,
    Recovered(Outage),
    GiveUp(Outage),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Working,
    Stopped(Outage),
    Reopened { outage: Outage, at: Instant },
}

pub(crate) struct Deliveries {
    heard: Instant,
    state: State,
}

impl Deliveries {
    pub(crate) fn starting(now: Instant) -> Self {
        Self { heard: now, state: State::Working }
    }

    pub(crate) fn samples(&mut self, now: Instant) {
        self.heard = now;
    }

    pub(crate) fn next(&mut self, now: Instant, output: OutputState) -> Next {
        let stopped = self.stopped(now, output);
        match self.state {
            State::Working => match stopped {
                Some(outage) => self.report(outage),
                None => Next::Wait,
            },
            State::Stopped(_) => Next::Reopen,
            State::Reopened { outage, at } => {
                if self.has_recovered(outage.direction, at, output) {
                    self.state = State::Working;
                    return Next::Recovered(outage);
                }
                if now.saturating_duration_since(at) < REOPEN_PAUSE {
                    return Next::Wait;
                }
                match (outage.direction, stopped) {
                    (_, None) => Next::Wait,
                    (Direction::Output, Some(found)) if found.direction == Direction::Input => {
                        self.report(found)
                    }
                    _ if now.saturating_duration_since(outage.since) >= REOPEN_LIMIT => {
                        Next::GiveUp(outage)
                    }
                    _ => Next::Reopen,
                }
            }
        }
    }

    pub(crate) fn reopened(&mut self, now: Instant) {
        if let State::Stopped(outage) | State::Reopened { outage, .. } = self.state {
            self.state = State::Reopened { outage, at: now };
        }
    }

    fn stopped(&self, now: Instant, output: OutputState) -> Option<Outage> {
        if now.saturating_duration_since(self.heard) > STALL_LIMIT {
            Some(Outage { direction: Direction::Input, since: self.heard })
        } else if output == OutputState::Closed {
            Some(Outage { direction: Direction::Output, since: now })
        } else {
            None
        }
    }

    fn has_recovered(&self, direction: Direction, reopened: Instant, output: OutputState) -> bool {
        match direction {
            Direction::Input => self.heard >= reopened && output != OutputState::Closed,
            Direction::Output => output == OutputState::Played,
        }
    }

    fn report(&mut self, outage: Outage) -> Next {
        self.state = State::Stopped(outage);
        Next::Report(outage.direction)
    }
}

#[cfg(test)]
mod tests;
