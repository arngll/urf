// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use urf::packet::link::{Mode, Reception};
use urf::station;
use urf::station::wire::Conditions;

pub(crate) const PERIOD: Duration = Duration::from_secs(5 * 60);
pub(crate) const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
pub(crate) const MOST_LEARNED: usize = 256;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Carried {
    pub(crate) frames: u64,
    pub(crate) bytes: u64,
}

impl Carried {
    fn add(&mut self, bytes: usize) {
        self.frames += 1;
        self.bytes += bytes as u64;
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Arrival {
    pub(crate) bytes: usize,
    pub(crate) reception: Option<Reception>,
    pub(crate) at: jiff::Timestamp,
    pub(crate) now: Instant,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Observed {
    pub(crate) heard_in: Option<Mode>,
    pub(crate) last_heard: Option<jiff::Timestamp>,
    pub(crate) sent: Carried,
    pub(crate) received: Carried,
    pub(crate) conditions: Option<Conditions>,
}

#[derive(Debug, Clone, Copy)]
struct Period {
    since: Instant,
    measured: u64,
    level: f64,
    snr_db: f64,
    corrected: u64,
    sent_again: u64,
}

impl Period {
    fn starting(since: Instant) -> Self {
        Self { since, measured: 0, level: 0.0, snr_db: 0.0, corrected: 0, sent_again: 0 }
    }

    fn measure(&mut self, reception: &Reception) {
        self.measured += 1;
        self.level += f64::from(reception.level);
        self.snr_db += f64::from(reception.snr_db);
        self.corrected += u64::from(reception.corrected.unwrap_or(0));
    }

    fn and(self, earlier: Self) -> Self {
        Self {
            since: earlier.since,
            measured: self.measured + earlier.measured,
            level: self.level + earlier.level,
            snr_db: self.snr_db + earlier.snr_db,
            corrected: self.corrected + earlier.corrected,
            sent_again: self.sent_again + earlier.sent_again,
        }
    }

    fn is_recent(&self, now: Instant) -> bool {
        now.duration_since(self.since) < 2 * PERIOD
    }

    fn conditions(&self, now: Instant) -> Option<Conditions> {
        let mean = |sum: f64| (sum / self.measured as f64) as f32;
        (self.measured > 0).then(|| Conditions {
            over: now.duration_since(self.since),
            frames: self.measured,
            level: mean(self.level),
            snr_db: mean(self.snr_db),
            corrected: self.corrected,
            retransmissions: self.sent_again,
        })
    }
}

#[derive(Debug)]
struct Record {
    heard_in: Option<Mode>,
    last_heard: Option<(jiff::Timestamp, Instant)>,
    sent: Carried,
    received: Carried,
    current: Period,
    before: Option<Period>,
}

impl Record {
    fn starting(now: Instant) -> Self {
        Self {
            heard_in: None,
            last_heard: None,
            sent: Carried::default(),
            received: Carried::default(),
            current: Period::starting(now),
            before: None,
        }
    }

    fn period(&mut self, now: Instant) -> &mut Period {
        if now.duration_since(self.current.since) >= PERIOD {
            self.before = Some(self.current);
            self.current = Period::starting(now);
        }
        &mut self.current
    }

    fn heard(&mut self, arrival: &Arrival) {
        self.last_heard = Some((arrival.at, arrival.now));
        self.received.add(arrival.bytes);
        if let Some(reception) = &arrival.reception {
            self.heard_in = reception.mode.or(self.heard_in);
            self.period(arrival.now).measure(reception);
        }
    }

    fn heard_lately(&self, now: Instant) -> bool {
        self.last_heard.is_some_and(|(_, heard)| now.duration_since(heard) < KEPT_FOR)
    }

    fn observed(&self, now: Instant) -> Observed {
        let recent = [Some(self.current), self.before].into_iter().flatten();
        let recent = recent.filter(|period| period.is_recent(now)).reduce(Period::and);
        Observed {
            heard_in: self.heard_in,
            last_heard: self.last_heard.map(|(at, _)| at),
            sent: self.sent,
            received: self.received,
            conditions: recent.and_then(|recent| recent.conditions(now)),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Stations {
    by_station: BTreeMap<station::Id, Record>,
}

impl Stations {
    pub(crate) fn heard(
        &mut self,
        station: station::Id,
        arrival: Arrival,
        configured: impl Fn(station::Id) -> bool,
    ) {
        if !self.by_station.contains_key(&station) && !configured(station) {
            self.make_room(configured, arrival.now);
        }
        let record = self.by_station.entry(station);
        record.or_insert_with(|| Record::starting(arrival.now)).heard(&arrival);
    }

    fn make_room(&mut self, configured: impl Fn(station::Id) -> bool, now: Instant) {
        self.by_station.retain(|&of, record| configured(of) || record.heard_lately(now));
        let learned = self.by_station.iter().filter(|(of, _)| !configured(**of));
        let heard = learned.map(|(&of, record)| (record.last_heard.map(|(_, heard)| heard), of));
        let heard: Vec<_> = heard.collect();
        if heard.len() >= MOST_LEARNED
            && let Some((_, oldest)) = heard.into_iter().min()
        {
            self.by_station.remove(&oldest);
        }
    }

    pub(crate) fn sent(
        &mut self,
        to: station::Id,
        bytes: usize,
        configured: impl Fn(station::Id) -> bool,
        now: Instant,
    ) {
        if configured(to) {
            self.by_station.entry(to).or_insert_with(|| Record::starting(now));
        }
        if let Some(record) = self.by_station.get_mut(&to) {
            record.sent.add(bytes);
        }
    }

    pub(crate) fn sent_again(&mut self, to: station::Id, frames: u64, now: Instant) {
        if let Some(record) = self.by_station.get_mut(&to) {
            record.period(now).sent_again += frames;
        }
    }

    pub(crate) fn last_heard(&self, station: station::Id) -> Option<Instant> {
        self.by_station.get(&station)?.last_heard.map(|(_, heard)| heard)
    }

    pub(crate) fn observed(
        &self,
        configured: impl Fn(station::Id) -> bool,
        now: Instant,
    ) -> BTreeMap<station::Id, Observed> {
        let listed = self.by_station.iter();
        let listed = listed.filter(|(of, record)| configured(**of) || record.heard_lately(now));
        listed.map(|(&of, record)| (of, record.observed(now))).collect()
    }
}

#[cfg(test)]
mod tests;
