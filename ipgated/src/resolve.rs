// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use urf::types::arp::{Operation, Packet};
use urf::types::station;

const ASK_EVERY: Duration = Duration::from_secs(5);
const ASKS: u8 = 3;
pub(crate) const UNREACHABLE_FOR: Duration = Duration::from_secs(60);
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(20 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Ask(Packet),
    Answer { to: station::Id, arp: Packet },
    Send { to: station::Id, packet: Bytes },
    Write(Vec<u8>),
}

#[derive(Debug, Clone, Copy)]
enum Entry {
    Fixed(station::Id),
    Learned { station: station::Id, at: Instant, asked: Option<Instant> },
    Unreachable { until: Instant },
}

#[derive(Debug, Clone)]
struct Waiting {
    packet: Bytes,
    asked: u8,
    next: Instant,
}

pub(crate) struct Resolve {
    asks_as: Option<station::Id>,
    table: BTreeMap<Ipv4Addr, Entry>,
    waiting: BTreeMap<Ipv4Addr, Waiting>,
}

impl Resolve {
    pub(crate) fn new(local: station::Id, fixed: BTreeMap<Ipv4Addr, station::Id>) -> Self {
        Self { asks_as: Some(local), ..Self::hosts(fixed) }
    }

    pub(crate) fn hosts(fixed: BTreeMap<Ipv4Addr, station::Id>) -> Self {
        let table = fixed.into_iter().map(|(at, station)| (at, Entry::Fixed(station))).collect();
        Self { asks_as: None, table, waiting: BTreeMap::new() }
    }

    pub(crate) fn packet(
        &mut self,
        now: Instant,
        ours: &[Ipv4Addr],
        next_hop: Ipv4Addr,
        packet: Bytes,
    ) -> Vec<Action> {
        match self.table.get(&next_hop).copied() {
            Some(Entry::Fixed(station)) => vec![Action::Send { to: station, packet }],
            Some(Entry::Learned { station, at, asked }) => {
                let send = Action::Send { to: station, packet };
                let stale = now.saturating_duration_since(at) >= ASK_AGAIN_AFTER;
                let recently =
                    asked.is_some_and(|asked| now.saturating_duration_since(asked) < ASK_EVERY);
                match self.request(ours, next_hop).filter(|_| stale && !recently) {
                    Some(ask) => {
                        self.table
                            .insert(next_hop, Entry::Learned { station, at, asked: Some(now) });
                        vec![send, ask]
                    }
                    None => vec![send],
                }
            }
            Some(Entry::Unreachable { until }) if now < until => {
                unreachable(ours, &packet).into_iter().collect()
            }
            Some(Entry::Unreachable { .. }) | None if self.asks_as.is_some() => {
                self.wait(now, ours, next_hop, packet)
            }
            Some(Entry::Unreachable { .. }) | None => {
                unreachable(ours, &packet).into_iter().collect()
            }
        }
    }

    fn wait(
        &mut self,
        now: Instant,
        ours: &[Ipv4Addr],
        at: Ipv4Addr,
        packet: Bytes,
    ) -> Vec<Action> {
        if let Some(waiting) = self.waiting.get_mut(&at) {
            waiting.packet = packet;
            return Vec::new();
        }
        self.table.remove(&at);
        self.waiting.insert(at, Waiting { packet, asked: 1, next: now + ASK_EVERY });
        self.request(ours, at).into_iter().collect()
    }

    pub(crate) fn heard(&mut self, now: Instant, ours: &[Ipv4Addr], arp: Packet) -> Vec<Action> {
        let mut actions = Vec::new();
        if !matches!(self.table.get(&arp.sender), Some(Entry::Fixed(_))) {
            let station = arp.sender_hardware;
            self.table.insert(arp.sender, Entry::Learned { station, at: now, asked: None });
            if let Some(waiting) = self.waiting.remove(&arp.sender) {
                actions.push(Action::Send { to: station, packet: waiting.packet });
            }
        }
        let answering = self.asks_as.filter(|_| arp.operation == Operation::Request);
        if let Some(local) = answering.filter(|_| ours.contains(&arp.target)) {
            let reply = Packet {
                operation: Operation::Reply,
                sender_hardware: local,
                sender: arp.target,
                target_hardware: Some(arp.sender_hardware),
                target: arp.sender,
            };
            actions.push(Action::Answer { to: arp.sender_hardware, arp: reply });
        }
        actions
    }

    pub(crate) fn tick(&mut self, now: Instant, ours: &[Ipv4Addr]) -> Vec<Action> {
        let due: Vec<Ipv4Addr> =
            self.waiting.iter().filter(|(_, w)| w.next <= now).map(|(&at, _)| at).collect();
        let mut actions = Vec::new();
        for at in due {
            let Some(waiting) = self.waiting.get_mut(&at) else { continue };
            if waiting.asked < ASKS {
                waiting.asked += 1;
                waiting.next = now + ASK_EVERY;
                actions.extend(self.request(ours, at));
            } else if let Some(waiting) = self.waiting.remove(&at) {
                self.table.insert(at, Entry::Unreachable { until: now + UNREACHABLE_FOR });
                actions.extend(unreachable(ours, &waiting.packet));
            }
        }
        actions
    }

    pub(crate) fn forget_waiting(&mut self) {
        self.waiting.clear();
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.waiting.values().map(|waiting| waiting.next).min()
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.waiting.len()
    }

    fn request(&self, ours: &[Ipv4Addr], target: Ipv4Addr) -> Option<Action> {
        let sender = *ours.first()?;
        Some(Action::Ask(Packet {
            operation: Operation::Request,
            sender_hardware: self.asks_as?,
            sender,
            target_hardware: None,
            target,
        }))
    }
}

fn unreachable(ours: &[Ipv4Addr], packet: &[u8]) -> Option<Action> {
    host_unreachable(ours, packet).map(Action::Write)
}

pub(crate) fn host_unreachable(ours: &[Ipv4Addr], packet: &[u8]) -> Option<Vec<u8>> {
    urf::codec::ip::host_unreachable(*ours.first()?, packet)
}

#[cfg(test)]
mod tests;
