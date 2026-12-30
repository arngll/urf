// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use urf::flexnet::codec::Ticks;
use urf::station;

use super::peer::Role;
use crate::netrom::routing::Via;

const BETWEEN_ANNOUNCEMENTS: Ticks = Ticks(3000);
const UNTIL_FORGOTTEN: Ticks = Ticks(1800);
const UNTIL_FIRST_CALL: Ticks = Ticks(3);
const MOST_NEIGHBORS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender {
    OurNode,
    FoundHere,
    OtherNeighbor,
    NewWithoutRoom,
    New,
}

impl Sender {
    pub fn new_to_node_with(neighbors: usize) -> Self {
        if neighbors < MOST_NEIGHBORS { Self::New } else { Self::NewWithoutRoom }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub role: Role,
    pub first_call: Ticks,
}

#[derive(Debug)]
pub struct Discovery<P> {
    local: station::Id,
    last_announced: BTreeMap<P, Option<Ticks>>,
    last_sign: BTreeMap<Via<P>, Ticks>,
}

impl<P: Copy + Ord> Discovery<P> {
    pub fn new(local: station::Id, ports: impl IntoIterator<Item = P>) -> Self {
        Self {
            local,
            last_announced: ports.into_iter().map(|port| (port, None)).collect(),
            last_sign: BTreeMap::new(),
        }
    }

    pub fn has_found(&self, neighbor: Via<P>) -> bool {
        self.last_sign.contains_key(&neighbor)
    }

    pub fn announcements_due(&mut self, now: Ticks, can_send: impl Fn(P) -> bool) -> Vec<P> {
        let mut due = Vec::new();
        for (&port, last) in &mut self.last_announced {
            let is_due = last.is_none_or(|last| now - last >= BETWEEN_ANNOUNCEMENTS);
            if is_due && can_send(port) {
                *last = Some(now);
                due.push(port);
            }
        }
        due
    }

    pub fn heard(&mut self, now: Ticks, from: Via<P>, sender: Sender) -> Option<Found> {
        match sender {
            Sender::OurNode | Sender::OtherNeighbor | Sender::NewWithoutRoom => None,
            Sender::FoundHere => {
                self.last_sign.insert(from, now);
                None
            }
            Sender::New => {
                self.last_sign.insert(from, now);
                let role = if self.local < from.id { Role::Active } else { Role::Passive };
                Some(Found { role, first_call: now + UNTIL_FIRST_CALL })
            }
        }
    }

    pub fn forget_silent(&mut self, now: Ticks, is_up: impl Fn(Via<P>) -> bool) -> Vec<Via<P>> {
        for (&neighbor, last) in &mut self.last_sign {
            if is_up(neighbor) {
                *last = now;
            }
        }
        let silent = self.last_sign.extract_if(.., |_, last| now - *last >= UNTIL_FORGOTTEN);
        silent.map(|(neighbor, _)| neighbor).collect()
    }
}

#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod tests;
