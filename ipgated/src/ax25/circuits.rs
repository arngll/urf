// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use urf::types::station;

use crate::resolve::{UNREACHABLE_FOR, host_unreachable};

const IDLE: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Connect(station::Id),
    Send { to: station::Id, packet: Bytes },
    Disconnect(station::Id),
    Write(Vec<u8>),
}

#[derive(Debug, Clone)]
enum State {
    Connecting { held: Option<Bytes> },
    Up { last: Instant },
    Closing { held: Option<Bytes> },
    Unreachable { until: Instant },
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Circuits {
    table: BTreeMap<station::Id, State>,
}

fn sent(to: station::Id, held: Option<Bytes>) -> Vec<Action> {
    held.map(|packet| Action::Send { to, packet }).into_iter().collect()
}

impl Circuits {
    pub(crate) fn packet(
        &mut self,
        now: Instant,
        ours: &[Ipv4Addr],
        to: station::Id,
        packet: Bytes,
    ) -> Vec<Action> {
        match self.table.get_mut(&to) {
            Some(State::Connecting { held } | State::Closing { held }) => {
                *held = Some(packet);
                vec![]
            }
            Some(State::Up { last }) => {
                *last = now;
                vec![Action::Send { to, packet }]
            }
            Some(State::Unreachable { until }) if now < *until => {
                host_unreachable(ours, &packet).map(Action::Write).into_iter().collect()
            }
            Some(State::Unreachable { .. }) | None => {
                self.table.insert(to, State::Connecting { held: Some(packet) });
                vec![Action::Connect(to)]
            }
        }
    }

    pub(crate) fn connected(&mut self, now: Instant, to: station::Id) -> Vec<Action> {
        match self.table.get(&to) {
            Some(State::Connecting { .. }) => self.up(now, to),
            Some(State::Up { .. }) => vec![],
            Some(State::Closing { .. } | State::Unreachable { .. }) | None => {
                vec![Action::Disconnect(to)]
            }
        }
    }

    pub(crate) fn answered(&mut self, now: Instant, from: station::Id) -> Vec<Action> {
        match self.table.get(&from) {
            Some(State::Up { .. } | State::Closing { .. }) => vec![],
            Some(State::Connecting { .. } | State::Unreachable { .. }) | None => self.up(now, from),
        }
    }

    fn up(&mut self, now: Instant, to: station::Id) -> Vec<Action> {
        match self.table.insert(to, State::Up { last: now }) {
            Some(State::Connecting { held }) => sent(to, held),
            _ => vec![],
        }
    }

    pub(crate) fn failed(
        &mut self,
        now: Instant,
        ours: &[Ipv4Addr],
        to: station::Id,
    ) -> Vec<Action> {
        let Some(State::Connecting { held }) = self.table.get(&to) else { return vec![] };
        let unreachable = held.as_ref().and_then(|packet| host_unreachable(ours, packet));
        self.table.insert(to, State::Unreachable { until: now + UNREACHABLE_FOR });
        unreachable.map(Action::Write).into_iter().collect()
    }

    pub(crate) fn carried(&mut self, now: Instant, with: station::Id) {
        if let Some(State::Up { last }) = self.table.get_mut(&with) {
            *last = now;
        }
    }

    pub(crate) fn closed(&mut self, to: station::Id) -> Vec<Action> {
        match self.table.remove(&to) {
            Some(State::Closing { held: Some(packet) }) => {
                self.table.insert(to, State::Connecting { held: Some(packet) });
                vec![Action::Connect(to)]
            }
            Some(State::Up { .. } | State::Closing { held: None }) | None => vec![],
            Some(state @ (State::Connecting { .. } | State::Unreachable { .. })) => {
                self.table.insert(to, state);
                vec![]
            }
        }
    }

    pub(crate) fn tick(&mut self, now: Instant) -> Vec<Action> {
        self.table
            .retain(|_, state| !matches!(state, State::Unreachable { until } if *until <= now));
        let idle = self.table.iter_mut().filter_map(|(to, state)| match state {
            State::Up { last } if now >= *last + IDLE => {
                *state = State::Closing { held: None };
                Some(Action::Disconnect(*to))
            }
            _ => None,
        });
        idle.collect()
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        let due = self.table.values().filter_map(|state| match state {
            State::Up { last } => Some(*last + IDLE),
            State::Unreachable { until } => Some(*until),
            State::Connecting { .. } | State::Closing { .. } => None,
        });
        due.min()
    }

    pub(crate) fn lost(&mut self) {
        self.table.clear();
    }
}

#[cfg(test)]
mod tests;
