// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use bytes::Bytes;
use urf::types::arngll;
use urf::types::arp::{Operation, Packet};

const ASK_EVERY: Duration = Duration::from_secs(5);
const ASKS: u8 = 3;
pub(crate) const UNREACHABLE_FOR: Duration = Duration::from_secs(60);
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(20 * 60);
const LINK_LOCAL: u128 = 0xFE80 << 112;
const PREFIX_BITS: u32 = 64;
const UNIVERSAL: u64 = 0x02 << 56;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action<H> {
    Ask(Packet<H>),
    Answer { to: H, arp: Packet<H> },
    Send { to: H, via: Ipv4Addr, packet: Bytes },
    Write(Vec<u8>),
}

#[derive(Debug, Clone, Copy)]
enum Entry<H> {
    Fixed { station: H, shunned: Option<Instant> },
    Learned { station: H, at: Instant, asked: Option<Instant> },
    Unreachable { until: Instant },
}

#[derive(Debug, Clone)]
struct Waiting {
    packet: Bytes,
    asked: u8,
    next: Instant,
}

pub(crate) struct Resolve<H> {
    local: H,
    table: BTreeMap<Ipv4Addr, Entry<H>>,
    waiting: BTreeMap<Ipv4Addr, Waiting>,
}

impl<H: Copy + PartialEq> Resolve<H> {
    pub(crate) fn new(local: H, fixed: BTreeMap<Ipv4Addr, H>) -> Self {
        let table = fixed
            .into_iter()
            .map(|(at, station)| (at, Entry::Fixed { station, shunned: None }))
            .collect();
        Self { local, table, waiting: BTreeMap::new() }
    }

    pub(crate) fn packet(
        &mut self,
        now: Instant,
        ours: &[Ipv4Addr],
        next_hop: Ipv4Addr,
        packet: Bytes,
    ) -> Vec<Action<H>> {
        match self.table.get(&next_hop).copied() {
            Some(Entry::Fixed { shunned: Some(until), .. }) if now < until => {
                unreachable(next_hop, &packet).into_iter().collect()
            }
            Some(Entry::Fixed { station, .. }) => {
                vec![Action::Send { to: station, via: next_hop, packet }]
            }
            Some(Entry::Learned { station, at, asked }) => {
                self.learned(now, ours, next_hop, (station, at, asked), packet)
            }
            Some(Entry::Unreachable { until }) if now < until => {
                unreachable(next_hop, &packet).into_iter().collect()
            }
            Some(Entry::Unreachable { .. }) | None => self.wait(now, ours, next_hop, packet),
        }
    }

    fn learned(
        &mut self,
        now: Instant,
        ours: &[Ipv4Addr],
        next_hop: Ipv4Addr,
        (station, at, asked): (H, Instant, Option<Instant>),
        packet: Bytes,
    ) -> Vec<Action<H>> {
        let send = Action::Send { to: station, via: next_hop, packet };
        let stale = now.saturating_duration_since(at) >= ASK_AGAIN_AFTER;
        let recently = asked.is_some_and(|asked| now.saturating_duration_since(asked) < ASK_EVERY);
        match self.request(ours, next_hop).filter(|_| stale && !recently) {
            Some(ask) => {
                self.table.insert(next_hop, Entry::Learned { station, at, asked: Some(now) });
                vec![send, ask]
            }
            None => vec![send],
        }
    }

    fn wait(
        &mut self,
        now: Instant,
        ours: &[Ipv4Addr],
        at: Ipv4Addr,
        packet: Bytes,
    ) -> Vec<Action<H>> {
        if let Some(waiting) = self.waiting.get_mut(&at) {
            waiting.packet = packet;
            return Vec::new();
        }
        self.table.remove(&at);
        self.waiting.insert(at, Waiting { packet, asked: 1, next: now + ASK_EVERY });
        self.request(ours, at).into_iter().collect()
    }

    pub(crate) fn heard(
        &mut self,
        now: Instant,
        ours: &[Ipv4Addr],
        arp: Packet<H>,
    ) -> Vec<Action<H>> {
        let mut actions = Vec::new();
        if !matches!(self.table.get(&arp.sender), Some(Entry::Fixed { .. })) {
            let station = arp.sender_hardware;
            self.table.insert(arp.sender, Entry::Learned { station, at: now, asked: None });
            if let Some(waiting) = self.waiting.remove(&arp.sender) {
                let via = arp.sender;
                actions.push(Action::Send { to: station, via, packet: waiting.packet });
            }
        }
        if arp.operation == Operation::Request && ours.contains(&arp.target) {
            let reply = Packet {
                operation: Operation::Reply,
                sender_hardware: self.local,
                sender: arp.target,
                target_hardware: Some(arp.sender_hardware),
                target: arp.sender,
            };
            actions.push(Action::Answer { to: arp.sender_hardware, arp: reply });
        }
        actions
    }

    pub(crate) fn unacknowledged(&mut self, now: Instant, station: H) {
        let until = now + UNREACHABLE_FOR;
        for entry in self.table.values_mut() {
            match entry {
                Entry::Fixed { station: at, shunned } if *at == station => *shunned = Some(until),
                Entry::Learned { station: at, .. } if *at == station => {
                    *entry = Entry::Unreachable { until };
                }
                Entry::Fixed { .. } | Entry::Learned { .. } | Entry::Unreachable { .. } => {}
            }
        }
    }

    pub(crate) fn tick(&mut self, now: Instant, ours: &[Ipv4Addr]) -> Vec<Action<H>> {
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
                actions.extend(unreachable(at, &waiting.packet));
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

    fn request(&self, ours: &[Ipv4Addr], target: Ipv4Addr) -> Option<Action<H>> {
        let sender = *ours.first()?;
        Some(Action::Ask(Packet {
            operation: Operation::Request,
            sender_hardware: self.local,
            sender,
            target_hardware: None,
            target,
        }))
    }
}

#[cfg_attr(not(test), expect(dead_code))]
pub(crate) fn link_local(identifier: arngll::Eui64) -> Ipv6Addr {
    let identifier = u64::from_be_bytes(identifier.octets()) ^ UNIVERSAL;
    Ipv6Addr::from(LINK_LOCAL | u128::from(identifier))
}

#[cfg_attr(not(test), expect(dead_code))]
pub(crate) fn station_at(address: Ipv6Addr) -> Option<arngll::Address> {
    let bits = u128::from(address);
    if bits >> PREFIX_BITS != LINK_LOCAL >> PREFIX_BITS {
        return None;
    }
    let identifier = (bits as u64) ^ UNIVERSAL;
    arngll::Eui64::from(identifier.to_be_bytes()).ham_addr().and_then(arngll::Address::of)
}

fn unreachable<H>(next_hop: Ipv4Addr, packet: &[u8]) -> Option<Action<H>> {
    host_unreachable(next_hop, packet).map(Action::Write)
}

pub(crate) fn host_unreachable(next_hop: Ipv4Addr, packet: &[u8]) -> Option<Vec<u8>> {
    urf::codec::ip::host_unreachable(next_hop, packet)
}

#[cfg(test)]
mod tests;
