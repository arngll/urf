// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::time::{Duration, Instant};

use urf::station;

use crate::LinkFrame;
use crate::ax25::{Lesson, Opening};
use crate::heard::Table;
use crate::hops::{Hop, Next};

pub mod tree;

const MOST_LEARNED: usize = 1024;
const MOST_REMEMBERED: usize = 1024;
const MOST_EXPECTED: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Onward<P> {
    Nowhere,
    Port(P),
    Each(Vec<P>),
}

#[derive(Debug)]
pub struct Ports<P> {
    taking_part: Vec<P>,
    bound: HashMap<Hop, P>,
    learned: Table<Hop, P>,
    remembered: Table<station::Id, Opening>,
    expected: Table<u16, P>,
}

impl<P: Copy + Eq> Ports<P> {
    pub fn joining(ports: Vec<P>, acknowledged_within: Duration, remembered_for: Duration) -> Self {
        Self {
            taking_part: ports,
            bound: HashMap::new(),
            learned: Table::holding(MOST_LEARNED),
            remembered: Table::holding(MOST_REMEMBERED).forgetting_after(remembered_for),
            expected: Table::holding(MOST_EXPECTED).forgetting_after(acknowledged_within),
        }
    }

    #[must_use]
    pub fn binding(self, bound: impl IntoIterator<Item = (Hop, P)>) -> Self {
        Self { bound: bound.into_iter().collect(), ..self }
    }

    pub fn set_taking_part(&mut self, ports: Vec<P>) {
        self.taking_part = ports;
    }

    pub fn forget_stations_after(&mut self, silence: Duration) {
        self.learned.forget_after(silence);
    }

    pub fn learn(&mut self, frame: &LinkFrame, from: P, now: Instant) {
        self.forget_silent(now);
        if let Some(station) = frame.sent_by()
            && !self.bound.contains_key(&station)
            && let Some(forgotten) = self.learned.heard(station, from, now)
        {
            self.forget_how_it_opened(forgotten);
        }
    }

    pub fn remembered(&mut self, station: station::Id, now: Instant) -> Option<Opening> {
        self.forget_silent(now);
        self.remembered.get(&station).copied()
    }

    pub fn remember(&mut self, station: station::Id, lesson: Lesson, now: Instant) {
        self.forget_silent(now);
        match lesson {
            Lesson::Negotiated(opening) => {
                self.remembered.heard(station, opening, now);
            }
            Lesson::Corrected(opening) => self.remembered.replace(&station, opening),
            Lesson::Called(opening) => {
                if self.remembered.get(&station).is_none() {
                    self.remembered.heard(station, opening, now);
                }
            }
        }
    }

    pub fn onward(&mut self, frame: &LinkFrame, raw: &[u8], from: P, now: Instant) -> Onward<P> {
        self.forget_silent(now);
        let onward = match frame.next_hop() {
            Next::Group(_) => self.every_other(from),
            Next::Station(next) => match self.port_of(&next) {
                Some(port) => self.toward(port, from),
                None => self.every_other(from),
            },
            Next::SenderOf(acknowledged) => match self.expected.take(&acknowledged) {
                Some(port) => self.toward(port, from),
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

    pub fn leaves_by(&mut self, next: Hop, from: P, now: Instant) -> Onward<P> {
        self.forget_silent(now);
        if !self.takes_part(from) {
            return Onward::Nowhere;
        }
        match self.port_of(&next) {
            Some(port) if self.takes_part(port) => Onward::Port(port),
            Some(_) => Onward::Nowhere,
            None => Onward::Each(self.taking_part.clone()),
        }
    }

    fn port_of(&self, station: &Hop) -> Option<P> {
        self.bound.get(station).or_else(|| self.learned.get(station)).copied()
    }

    fn takes_part(&self, port: P) -> bool {
        self.taking_part.contains(&port)
    }

    fn toward(&self, port: P, from: P) -> Onward<P> {
        if port != from && self.takes_part(from) && self.takes_part(port) {
            Onward::Port(port)
        } else {
            Onward::Nowhere
        }
    }

    fn every_other(&self, from: P) -> Onward<P> {
        if !self.takes_part(from) {
            return Onward::Nowhere;
        }
        let others: Vec<P> =
            self.taking_part.iter().copied().filter(|&port| port != from).collect();
        if others.is_empty() { Onward::Nowhere } else { Onward::Each(others) }
    }

    fn expect(&mut self, acknowledgment: u16, from: P, now: Instant) {
        if self.expected.get(&acknowledgment).is_none_or(|&port| port == from) {
            self.expected.heard(acknowledgment, from, now);
        }
    }

    fn forget_silent(&mut self, now: Instant) {
        for station in self.learned.forget_silent(now) {
            self.forget_how_it_opened(station);
        }
        self.remembered.forget_silent(now);
        self.expected.forget_silent(now);
    }

    fn forget_how_it_opened(&mut self, station: Hop) {
        if let Hop::Ax25(id) = station {
            self.remembered.take(&id);
        }
    }
}

#[cfg(test)]
mod tests;
