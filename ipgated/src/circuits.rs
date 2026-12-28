// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use bytes::Bytes;

use crate::resolve::{UNREACHABLE_FOR, host_unreachable};

const IDLE: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action<K> {
    Connect(K),
    Send { to: K, via: Ipv4Addr, packet: Bytes },
    Disconnect(K),
    StopReading(u64),
    Unreachable(Option<Vec<u8>>),
    Drop,
}

#[derive(Debug, Clone)]
enum State {
    Connecting { held: Option<Held> },
    Up { last: Instant },
    Closing { held: Option<Held> },
    Unreachable { until: Instant },
}

impl State {
    fn held(self) -> Option<Held> {
        match self {
            Self::Connecting { held } | Self::Closing { held } => held,
            Self::Up { .. } | Self::Unreachable { .. } => None,
        }
    }

    fn last_carried(&mut self) -> Option<&mut Instant> {
        match self {
            Self::Up { last } => Some(last),
            Self::Connecting { .. } | Self::Closing { .. } | Self::Unreachable { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Crossing {
    Answered,
    Placed,
}

#[derive(Debug, Clone)]
pub(crate) struct Circuits<K> {
    crossing: Crossing,
    table: BTreeMap<K, State>,
    readers: BTreeMap<u64, Instant>,
}

#[derive(Debug, Clone)]
struct Held {
    via: Ipv4Addr,
    packet: Bytes,
}

fn sent<K>(to: K, held: Option<Held>) -> Vec<Action<K>> {
    held.map(|Held { via, packet }| Action::Send { to, via, packet }).into_iter().collect()
}

impl<K: Ord + Copy> Circuits<K> {
    pub(crate) fn new(crossing: Crossing) -> Self {
        Self { crossing, table: BTreeMap::new(), readers: BTreeMap::new() }
    }

    pub(crate) fn packet(
        &mut self,
        now: Instant,
        to: K,
        via: Ipv4Addr,
        packet: Bytes,
    ) -> Vec<Action<K>> {
        match self.table.get_mut(&to) {
            Some(State::Connecting { held } | State::Closing { held }) => {
                let replaced = held.replace(Held { via, packet });
                replaced.map(|_| Action::Drop).into_iter().collect()
            }
            Some(State::Up { last }) => {
                *last = now;
                vec![Action::Send { to, via, packet }]
            }
            Some(State::Unreachable { until }) if now < *until => {
                vec![Action::Unreachable(host_unreachable(via, &packet))]
            }
            Some(State::Unreachable { .. }) | None => {
                self.table.insert(to, State::Connecting { held: Some(Held { via, packet }) });
                vec![Action::Connect(to)]
            }
        }
    }

    pub(crate) fn connected(&mut self, now: Instant, to: K) -> Vec<Action<K>> {
        match self.table.get(&to) {
            Some(State::Connecting { .. }) => self.up(now, to),
            Some(State::Up { .. }) => vec![],
            Some(State::Closing { .. } | State::Unreachable { .. }) | None => {
                vec![Action::Disconnect(to)]
            }
        }
    }

    pub(crate) fn answered(&mut self, now: Instant, from: K) -> Option<Vec<Action<K>>> {
        match self.table.get(&from) {
            Some(State::Up { .. } | State::Closing { .. }) => None,
            Some(State::Connecting { .. }) if self.crossing == Crossing::Placed => None,
            Some(State::Connecting { .. } | State::Unreachable { .. }) | None => {
                Some(self.up(now, from))
            }
        }
    }

    fn up(&mut self, now: Instant, to: K) -> Vec<Action<K>> {
        match self.table.insert(to, State::Up { last: now }) {
            Some(State::Connecting { held }) => sent(to, held),
            _ => vec![],
        }
    }

    pub(crate) fn failed(&mut self, now: Instant, to: K) -> Vec<Action<K>> {
        let Some(State::Connecting { held }) = self.table.get(&to) else { return vec![] };
        let unreachable =
            held.as_ref().map(|held| Action::Unreachable(host_unreachable(held.via, &held.packet)));
        self.table.insert(to, State::Unreachable { until: now + UNREACHABLE_FOR });
        unreachable.into_iter().collect()
    }

    pub(crate) fn read(&mut self, now: Instant, circuit: u64) {
        self.readers.insert(circuit, now);
    }

    pub(crate) fn carried(&mut self, now: Instant, with: K, circuit: u64) {
        let sending = self.table.get_mut(&with).and_then(State::last_carried);
        if let Some(last) = self.readers.get_mut(&circuit).or(sending) {
            *last = now;
        }
    }

    pub(crate) fn closed(&mut self, to: K) -> Vec<Action<K>> {
        match self.table.remove(&to) {
            Some(State::Closing { held: Some(held) }) => {
                self.table.insert(to, State::Connecting { held: Some(held) });
                vec![Action::Connect(to)]
            }
            Some(State::Up { .. } | State::Closing { held: None }) | None => vec![],
            Some(state @ (State::Connecting { .. } | State::Unreachable { .. })) => {
                self.table.insert(to, state);
                vec![]
            }
        }
    }

    pub(crate) fn tick(&mut self, now: Instant) -> Vec<Action<K>> {
        self.table
            .retain(|_, state| !matches!(state, State::Unreachable { until } if *until <= now));
        let idle = self.table.iter_mut().filter_map(|(to, state)| match state {
            State::Up { last } if now >= *last + IDLE => {
                *state = State::Closing { held: None };
                Some(Action::Disconnect(*to))
            }
            _ => None,
        });
        let quiet =
            self.readers.extract_if(.., |_, last| now >= *last + IDLE).map(|(circuit, _)| circuit);
        idle.chain(quiet.map(Action::StopReading)).collect()
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        let due = self.table.values().filter_map(|state| match state {
            State::Up { last } => Some(*last + IDLE),
            State::Unreachable { until } => Some(*until),
            State::Connecting { .. } | State::Closing { .. } => None,
        });
        due.chain(self.readers.values().map(|last| *last + IDLE)).min()
    }

    pub(crate) fn lost(&mut self) -> Vec<Action<K>> {
        self.readers.clear();
        let held = std::mem::take(&mut self.table).into_values().filter_map(State::held);
        held.map(|_| Action::Drop).collect()
    }
}

#[cfg(test)]
mod tests;
