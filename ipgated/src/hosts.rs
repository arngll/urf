// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;

use crate::resolve::{UNREACHABLE_FOR, host_unreachable};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action<A> {
    Send { to: A, via: Ipv4Addr, packet: Bytes },
    Unreachable(Option<Vec<u8>>),
}

#[derive(Debug, Clone)]
pub(crate) struct Hosts<A> {
    table: BTreeMap<Ipv4Addr, A>,
    unreachable: BTreeMap<Ipv4Addr, Instant>,
}

fn unreachable<A>(next_hop: Ipv4Addr, packet: &[u8]) -> Vec<Action<A>> {
    vec![Action::Unreachable(host_unreachable(next_hop, packet))]
}

impl<A: Clone + PartialEq> Hosts<A> {
    pub(crate) fn new(table: BTreeMap<Ipv4Addr, A>) -> Self {
        Self { table, unreachable: BTreeMap::new() }
    }

    pub(crate) fn packet(
        &mut self,
        now: Instant,
        next_hop: Ipv4Addr,
        packet: Bytes,
    ) -> Vec<Action<A>> {
        let shunned = self.unreachable.get(&next_hop).is_some_and(|until| now < *until);
        match self.table.get(&next_hop) {
            Some(to) if !shunned => vec![Action::Send { to: to.clone(), via: next_hop, packet }],
            _ => unreachable(next_hop, &packet),
        }
    }

    pub(crate) fn no_route(
        &mut self,
        now: Instant,
        node: &A,
        via: Ipv4Addr,
        packet: &[u8],
    ) -> Vec<Action<A>> {
        let until = now + UNREACHABLE_FOR;
        let at = self.table.iter().filter(|(_, to)| *to == node).map(|(at, _)| *at);
        let at: Vec<Ipv4Addr> = at.collect();
        self.unreachable.extend(at.into_iter().map(|at| (at, until)));
        unreachable(via, packet)
    }

    pub(crate) fn serves(&self, at: &A) -> bool {
        self.table.values().any(|to| to == at)
    }

    pub(crate) fn tick(&mut self, now: Instant) {
        self.unreachable.retain(|_, until| now < *until);
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.unreachable.values().min().copied()
    }
}

#[cfg(test)]
mod tests;
