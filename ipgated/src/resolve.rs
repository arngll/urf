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

pub(crate) trait Family<H>: Copy + Ord {
    fn unreachable(next_hop: Self, packet: &[u8]) -> Option<Vec<u8>>;

    fn read(self) -> Option<H> {
        None
    }
}

impl<H> Family<H> for Ipv4Addr {
    fn unreachable(next_hop: Self, packet: &[u8]) -> Option<Vec<u8>> {
        host_unreachable(next_hop, packet)
    }
}

impl Family<arngll::Address> for Ipv6Addr {
    fn unreachable(next_hop: Self, packet: &[u8]) -> Option<Vec<u8>> {
        urf::codec::ipv6::address_unreachable(next_hop, packet)
    }

    fn read(self) -> Option<arngll::Address> {
        station_at(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action<P, H> {
    Ask { target: P, from: P },
    Answer { target: P, asker: Option<(P, H)> },
    Send { to: H, via: P, packet: Bytes },
    Unreachable(Option<Vec<u8>>),
    Drop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Heard<P, H> {
    pub(crate) sender: Option<P>,
    pub(crate) station: H,
    pub(crate) asking: Option<P>,
}

impl<H> From<Packet<H>> for Heard<Ipv4Addr, H> {
    fn from(arp: Packet<H>) -> Self {
        let asking = (arp.operation == Operation::Request).then_some(arp.target);
        Self { sender: Some(arp.sender), station: arp.sender_hardware, asking }
    }
}

pub(crate) fn request<H>(local: H, from: Ipv4Addr, target: Ipv4Addr) -> Packet<H> {
    let operation = Operation::Request;
    Packet { operation, sender_hardware: local, sender: from, target_hardware: None, target }
}

pub(crate) fn reply_to<H>(
    local: H,
    target: Ipv4Addr,
    (asker, station): (Ipv4Addr, H),
) -> Packet<H> {
    Packet {
        operation: Operation::Reply,
        sender_hardware: local,
        sender: target,
        target_hardware: Some(station),
        target: asker,
    }
}

#[derive(Debug, Clone, Copy)]
enum Entry<H> {
    Fixed { station: H, shunned: Option<Instant> },
    Learned { station: H, at: Instant, asked: Option<Instant> },
    Read { station: H },
    Doubted,
    Unreachable { until: Instant },
}

#[derive(Debug, Clone)]
struct Waiting {
    packet: Bytes,
    asked: u8,
    next: Instant,
}

pub(crate) struct Resolve<P, H> {
    table: BTreeMap<P, Entry<H>>,
    waiting: BTreeMap<P, Waiting>,
}

impl<P: Family<H>, H: Copy + PartialEq> Resolve<P, H> {
    pub(crate) fn new(fixed: BTreeMap<P, H>) -> Self {
        let table = fixed
            .into_iter()
            .map(|(at, station)| (at, Entry::Fixed { station, shunned: None }))
            .collect();
        Self { table, waiting: BTreeMap::new() }
    }

    pub(crate) fn packet(
        &mut self,
        now: Instant,
        ours: &[P],
        next_hop: P,
        packet: Bytes,
    ) -> Vec<Action<P, H>> {
        match self.table.get(&next_hop).copied() {
            Some(entry) => self.entered(now, ours, next_hop, entry, packet),
            None => match next_hop.read() {
                Some(station) => {
                    self.table.insert(next_hop, Entry::Read { station });
                    vec![Action::Send { to: station, via: next_hop, packet }]
                }
                None => self.wait(now, ours, next_hop, packet),
            },
        }
    }

    fn entered(
        &mut self,
        now: Instant,
        ours: &[P],
        next_hop: P,
        entry: Entry<H>,
        packet: Bytes,
    ) -> Vec<Action<P, H>> {
        match entry {
            Entry::Fixed { shunned: Some(until), .. } | Entry::Unreachable { until }
                if now < until =>
            {
                vec![unreachable(next_hop, &packet)]
            }
            Entry::Fixed { station, .. } | Entry::Read { station } => {
                vec![Action::Send { to: station, via: next_hop, packet }]
            }
            Entry::Learned { station, at, asked } => {
                self.learned(now, ours, next_hop, (station, at, asked), packet)
            }
            Entry::Unreachable { .. } | Entry::Doubted => self.wait(now, ours, next_hop, packet),
        }
    }

    fn learned(
        &mut self,
        now: Instant,
        ours: &[P],
        next_hop: P,
        (station, at, asked): (H, Instant, Option<Instant>),
        packet: Bytes,
    ) -> Vec<Action<P, H>> {
        let send = Action::Send { to: station, via: next_hop, packet };
        let stale = now.saturating_duration_since(at) >= ASK_AGAIN_AFTER;
        let recently = asked.is_some_and(|asked| now.saturating_duration_since(asked) < ASK_EVERY);
        match ask(ours, next_hop).filter(|_| stale && !recently) {
            Some(ask) => {
                self.table.insert(next_hop, Entry::Learned { station, at, asked: Some(now) });
                vec![send, ask]
            }
            None => vec![send],
        }
    }

    fn wait(&mut self, now: Instant, ours: &[P], at: P, packet: Bytes) -> Vec<Action<P, H>> {
        if let Some(waiting) = self.waiting.get_mut(&at) {
            waiting.packet = packet;
            return vec![Action::Drop];
        }
        self.waiting.insert(at, Waiting { packet, asked: 1, next: now + ASK_EVERY });
        ask(ours, at).into_iter().collect()
    }

    pub(crate) fn heard(
        &mut self,
        now: Instant,
        ours: &[P],
        heard: Heard<P, H>,
    ) -> Vec<Action<P, H>> {
        let mut actions: Vec<_> = heard
            .sender
            .and_then(|sender| self.learn(now, sender, heard.station))
            .into_iter()
            .collect();
        if let Some(target) = heard.asking.filter(|target| ours.contains(target)) {
            let asker = heard.sender.map(|sender| (sender, heard.station));
            actions.push(Action::Answer { target, asker });
        }
        actions
    }

    fn learn(&mut self, now: Instant, sender: P, station: H) -> Option<Action<P, H>> {
        if matches!(self.table.get(&sender), Some(Entry::Fixed { .. })) {
            return None;
        }
        self.table.insert(sender, Entry::Learned { station, at: now, asked: None });
        let waiting = self.waiting.remove(&sender)?;
        Some(Action::Send { to: station, via: sender, packet: waiting.packet })
    }

    pub(crate) fn unacknowledged(
        &mut self,
        now: Instant,
        ours: &[P],
        station: H,
        via: P,
        packet: Bytes,
    ) -> Vec<Action<P, H>> {
        if self.doubt(now, station).contains(&via) {
            return self.wait(now, ours, via, packet);
        }
        vec![unreachable(via, &packet)]
    }

    fn doubt(&mut self, now: Instant, station: H) -> Vec<P> {
        let until = now + UNREACHABLE_FOR;
        let mut doubted = Vec::new();
        for (&at, entry) in &mut self.table {
            match *entry {
                Entry::Fixed { station: s, .. } if s == station => {
                    *entry = Entry::Fixed { station, shunned: Some(until) };
                }
                Entry::Learned { station: s, .. } if s == station => {
                    *entry = Entry::Unreachable { until };
                }
                Entry::Read { station: s } if s == station => {
                    *entry = Entry::Doubted;
                    doubted.push(at);
                }
                _ => {}
            }
        }
        doubted
    }

    fn forget_unreachable(&mut self, now: Instant) {
        self.table
            .retain(|_, entry| !matches!(entry, Entry::Unreachable { until } if *until <= now));
    }

    pub(crate) fn tick(&mut self, now: Instant, ours: &[P]) -> Vec<Action<P, H>> {
        self.forget_unreachable(now);
        let due: Vec<P> =
            self.waiting.iter().filter(|(_, w)| w.next <= now).map(|(&at, _)| at).collect();
        let mut actions = Vec::new();
        for at in due {
            let Some(waiting) = self.waiting.get_mut(&at) else { continue };
            if waiting.asked < ASKS {
                waiting.asked += 1;
                waiting.next = now + ASK_EVERY;
                actions.extend(ask(ours, at));
            } else if let Some(waiting) = self.waiting.remove(&at) {
                self.table.insert(at, Entry::Unreachable { until: now + UNREACHABLE_FOR });
                actions.push(unreachable(at, &waiting.packet));
            }
        }
        actions
    }

    pub(crate) fn forget_waiting(&mut self) -> Vec<Action<P, H>> {
        std::mem::take(&mut self.waiting).into_values().map(|_| Action::Drop).collect()
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        let until = self.table.values().filter_map(|entry| match entry {
            Entry::Unreachable { until } => Some(*until),
            _ => None,
        });
        self.waiting.values().map(|waiting| waiting.next).chain(until).min()
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.waiting.len()
    }
}

fn ask<P: Copy, H>(ours: &[P], target: P) -> Option<Action<P, H>> {
    Some(Action::Ask { target, from: *ours.first()? })
}

pub(crate) fn link_local(identifier: arngll::Eui64) -> Ipv6Addr {
    let identifier = u64::from_be_bytes(identifier.octets()) ^ UNIVERSAL;
    Ipv6Addr::from(LINK_LOCAL | u128::from(identifier))
}

pub(crate) fn station_at(address: Ipv6Addr) -> Option<arngll::Address> {
    let bits = u128::from(address);
    if bits >> PREFIX_BITS != LINK_LOCAL >> PREFIX_BITS {
        return None;
    }
    let identifier = (bits as u64) ^ UNIVERSAL;
    arngll::Eui64::from(identifier.to_be_bytes()).ham_addr().and_then(arngll::Address::of)
}

fn unreachable<P: Family<H>, H>(next_hop: P, packet: &[u8]) -> Action<P, H> {
    Action::Unreachable(P::unreachable(next_hop, packet))
}

pub(crate) fn host_unreachable(next_hop: Ipv4Addr, packet: &[u8]) -> Option<Vec<u8>> {
    urf::codec::ip::host_unreachable(next_hop, packet)
}

#[cfg(test)]
mod tests;
