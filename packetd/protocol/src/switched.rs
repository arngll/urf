// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use crate::LinkFrame;
use crate::heard::Table;
use crate::hops::{Hop, Next};

pub mod tree;

const MOST_LEARNED: usize = 1024;
const MOST_EXPECTED: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Onward<P> {
    Nowhere,
    Port(P),
    Each(Vec<P>),
}

#[derive(Debug)]
pub struct Ports<P> {
    joined: Vec<P>,
    learned: Table<Hop, P>,
    expected: Table<u16, P>,
}

impl<P: Copy + Eq> Ports<P> {
    pub fn joining(ports: Vec<P>, acknowledged_within: Duration) -> Self {
        Self {
            joined: ports,
            learned: Table::holding(MOST_LEARNED),
            expected: Table::holding(MOST_EXPECTED).forgetting_after(acknowledged_within),
        }
    }

    pub fn learn(&mut self, frame: &LinkFrame, from: P, now: Instant) {
        self.forget_silent(now);
        if let Some(station) = frame.sent_by() {
            self.learned.heard(station, from, now);
        }
    }

    pub fn onward(&mut self, frame: &LinkFrame, raw: &[u8], from: P, now: Instant) -> Onward<P> {
        self.forget_silent(now);
        let onward = match frame.next_hop() {
            Next::Group(_) => self.every_other(from),
            Next::Station(next) => match self.learned.get(&next) {
                Some(&port) => toward(port, from),
                None => self.every_other(from),
            },
            Next::SenderOf(acknowledged) => match self.expected.take(&acknowledged) {
                Some(port) => toward(port, from),
                None => Onward::Nowhere,
            },
        };
        if onward != Onward::Nowhere
            && let Some(acknowledgment) = frame.asks_for(raw)
        {
            self.expect(acknowledgment, from, now);
        }
        onward
    }

    pub fn leaves_by(&mut self, next: Hop, now: Instant) -> Onward<P> {
        self.forget_silent(now);
        match self.learned.get(&next) {
            Some(&port) => Onward::Port(port),
            None => Onward::Each(self.joined.clone()),
        }
    }

    fn every_other(&self, from: P) -> Onward<P> {
        Onward::Each(self.joined.iter().copied().filter(|&port| port != from).collect())
    }

    fn expect(&mut self, acknowledgment: u16, from: P, now: Instant) {
        if self.expected.get(&acknowledgment).is_none_or(|&port| port == from) {
            self.expected.heard(acknowledgment, from, now);
        }
    }

    fn forget_silent(&mut self, now: Instant) {
        self.learned.forget_silent(now);
        self.expected.forget_silent(now);
    }
}

fn toward<P: Copy + Eq>(port: P, from: P) -> Onward<P> {
    if port == from { Onward::Nowhere } else { Onward::Port(port) }
}

#[cfg(test)]
mod tests;
