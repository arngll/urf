// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::ops::RangeInclusive;

use urf::flexnet::Addresses;
use urf::flexnet::codec::{Announcement, Ceiling, Entry, Ticks};
use urf::station::{self, Callsign, Ssid, SsidRange};

use super::Permits;

const HIGHEST_CEILING: u32 = 3000;
const LOWEST_CEILING: u32 = 16;
const CEILING_INTERVAL: Ticks = Ticks(1200);
const CEILING_INTERVAL_AFTER_REFUSAL: Ticks = Ticks(300);

const MOST_DESTINATIONS: usize = 2000;
const LOWER_CEILING_ABOVE: usize = 1990;
const RAISE_CEILING_BELOW: usize = 1950;

const HIGHEST_COST_THAT_SETS_THE_HOLD: u32 = 600;
const SHORTEST_HOLD: Ticks = Ticks(600);
const LONGEST_HOLD: Ticks = Ticks(1800);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub ssids: SsidRange,
    pub cost: NonZeroU32,
    pub via: station::Id,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Destination {
    pub lowest: station::Id,
    pub route: Route,
    pub held_down: bool,
}

#[derive(Debug, Clone)]
pub struct Table {
    own_addresses: RangeInclusive<station::Id>,
    neighbors: Vec<Neighbor>,
    routes: BTreeMap<station::Id, Route>,
    held_until: BTreeMap<station::Id, Ticks>,
    now: Ticks,
    ceiling: u32,
    ceiling_changes_at: Ticks,
    refused: bool,
}

impl Table {
    pub fn new(
        callsign: Callsign,
        ssids: SsidRange,
        neighbors: impl IntoIterator<Item = station::Id>,
        now: Ticks,
    ) -> Self {
        let lowest = station::Id::new(callsign, ssids.lowest());
        let neighbors = neighbors.into_iter().map(|address| Neighbor { address, exchange: None });
        Self {
            own_addresses: lowest..=lowest.with_ssid(ssids.highest()),
            neighbors: neighbors.collect(),
            routes: BTreeMap::new(),
            held_until: BTreeMap::new(),
            now,
            ceiling: HIGHEST_CEILING,
            ceiling_changes_at: now + CEILING_INTERVAL,
            refused: false,
        }
    }

    pub fn add_neighbor(&mut self, address: station::Id) {
        self.neighbors.push(Neighbor { address, exchange: None });
    }

    pub fn remove_neighbor(&mut self, address: station::Id) {
        self.forget(address);
        self.neighbors.retain(|known| known.address != address);
    }

    pub fn hello(&mut self, neighbor: station::Id, ssids: SsidRange) {
        self.replace_exchange(neighbor, Some(Exchange::new(ssids)));
    }

    pub fn forget(&mut self, neighbor: station::Id) {
        self.replace_exchange(neighbor, None);
    }

    pub fn link_cost(&mut self, neighbor: station::Id, cost: NonZeroU32) {
        if let Some(exchange) = self.exchange_mut(neighbor) {
            let route = Route { ssids: exchange.ssids, cost, via: neighbor };
            exchange.heard.insert(neighbor, route);
            self.choose(neighbor);
        }
    }

    pub fn announced(&mut self, neighbor: station::Id, entries: &[Entry]) {
        for entry in entries {
            self.learn(neighbor, entry);
        }
    }

    pub fn ceiling(&mut self, neighbor: station::Id, ceiling: Ceiling) {
        if let Some(exchange) = self.exchange_mut(neighbor) {
            exchange.ceiling = ceiling.highest_cost;
            if ceiling.resend {
                exchange.told.values_mut().for_each(|told| told.asked_again = true);
            }
        }
    }

    pub fn pause(&mut self, neighbor: station::Id) {
        if let Some(exchange) = self.exchange_mut(neighbor) {
            exchange.paused = true;
        }
    }

    pub fn resume(&mut self, neighbor: station::Id) {
        if let Some(exchange) = self.exchange_mut(neighbor) {
            exchange.paused = false;
        }
    }

    pub fn tick(&mut self, now: Ticks) {
        self.now = now;
        self.held_until.retain(|_, until| *until > now);
        if now >= self.ceiling_changes_at {
            self.change_ceiling();
        }
    }

    pub fn owed(&self, neighbor: station::Id, permits: Permits) -> Vec<Entry> {
        let Some(exchange) = self.exchange(neighbor) else {
            return Vec::new();
        };
        let destinations: BTreeSet<&station::Id> =
            self.routes.keys().chain(exchange.told.keys()).collect();
        destinations
            .into_iter()
            .filter_map(|&destination| self.wants(neighbor, exchange, destination, permits))
            .collect()
    }

    pub fn sent(&mut self, neighbor: station::Id, entries: &[Entry]) {
        let Some(exchange) = self.exchange_mut(neighbor) else {
            return;
        };
        for entry in entries {
            let destination = lowest_address(entry);
            match entry.announcement {
                Announcement::Cost(cost) => {
                    let figure = Figure(cost);
                    let told = Told { ssids: entry.ssids, figure, asked_again: false };
                    exchange.told.insert(destination, told);
                }
                Announcement::Withdrawal => {
                    exchange.told.remove(&destination);
                }
            }
        }
    }

    pub fn owed_ceiling(&self, neighbor: station::Id) -> Option<Ceiling> {
        let exchange = self.exchange(neighbor)?;
        let owed = exchange.ceiling_told != self.ceiling || exchange.ask_again;
        owed.then_some(Ceiling { highest_cost: self.ceiling, resend: exchange.ask_again })
    }

    pub fn ceiling_sent(&mut self, neighbor: station::Id, ceiling: Ceiling) {
        if let Some(exchange) = self.exchange_mut(neighbor) {
            exchange.ceiling_told = ceiling.highest_cost;
            exchange.ask_again &= !ceiling.resend;
        }
    }

    pub fn resolve(&self, address: station::Id) -> Option<Route> {
        let entry_for_address = self.routes.get(&address);
        let cheapest_range = || {
            self.routes
                .range(address.with_ssid(Ssid::S0)..address)
                .map(|(_, route)| route)
                .filter(|route| route.ssids.highest() >= address.ssid())
                .min_by_key(|route| route.cost)
        };
        entry_for_address.or_else(cheapest_range).copied()
    }

    pub fn range_of(&self, neighbor: station::Id) -> Option<Addresses> {
        let ssids = self.exchange(neighbor)?.ssids;
        Some(Addresses { callsign: neighbor.callsign(), ssids })
    }

    pub fn destinations(&self) -> impl Iterator<Item = Destination> {
        self.routes.iter().map(|(&lowest, &route)| Destination {
            lowest,
            route,
            held_down: self.is_held_down(lowest),
        })
    }

    fn exchange(&self, neighbor: station::Id) -> Option<&Exchange> {
        self.neighbors.iter().find(|known| known.address == neighbor)?.exchange.as_ref()
    }

    fn exchange_mut(&mut self, neighbor: station::Id) -> Option<&mut Exchange> {
        self.neighbors.iter_mut().find(|known| known.address == neighbor)?.exchange.as_mut()
    }

    fn replace_exchange(&mut self, neighbor: station::Id, exchange: Option<Exchange>) {
        let Some(known) = self.neighbors.iter_mut().find(|known| known.address == neighbor) else {
            return;
        };
        let ended = std::mem::replace(&mut known.exchange, exchange);
        for destination in ended.into_iter().flat_map(|ended| ended.heard.into_keys()) {
            self.choose(destination);
        }
    }

    fn learn(&mut self, neighbor: station::Id, entry: &Entry) {
        let destination = lowest_address(entry);
        if destination == *self.own_addresses.start() || destination == neighbor {
            return;
        }
        let cost = match entry.announcement {
            Announcement::Cost(cost) if cost.get() <= self.ceiling => Some(cost),
            Announcement::Cost(_) | Announcement::Withdrawal => None,
        };
        let is_new = cost.is_some() && !self.routes.contains_key(&destination);
        if is_new && self.routes.len() >= MOST_DESTINATIONS {
            self.refuse();
            return;
        }
        let Some(exchange) = self.exchange_mut(neighbor) else {
            return;
        };
        match cost {
            Some(cost) => {
                let route = Route { ssids: entry.ssids, cost, via: neighbor };
                exchange.heard.insert(destination, route);
            }
            None => {
                exchange.heard.remove(&destination);
            }
        }
        self.choose(destination);
    }

    fn choose(&mut self, destination: station::Id) {
        let exchanges = self.neighbors.iter().filter_map(|neighbor| neighbor.exchange.as_ref());
        let best = exchanges
            .filter_map(|exchange| exchange.heard.get(&destination))
            .min_by_key(|route| route.cost)
            .copied();
        let before = match best {
            Some(route) => self.routes.insert(destination, route),
            None => self.routes.remove(&destination),
        };
        let Some(before) = before else {
            return;
        };
        let hold = match best {
            Some(route) if route.cost <= before.cost => return,
            Some(route) if route.cost.get() <= HIGHEST_COST_THAT_SETS_THE_HOLD => {
                SHORTEST_HOLD + Ticks(2 * route.cost.get())
            }
            Some(_) | None => LONGEST_HOLD,
        };
        let until = self.now + hold;
        let held_until = self.held_until.entry(destination).or_insert(until);
        *held_until = until.max(*held_until);
    }

    fn is_held_down(&self, destination: station::Id) -> bool {
        self.held_until.contains_key(&destination)
    }

    fn wants(
        &self,
        neighbor: station::Id,
        exchange: &Exchange,
        destination: station::Id,
        permits: Permits,
    ) -> Option<Entry> {
        let told = exchange.told.get(&destination);
        let Some(offer) = self.offer(neighbor, exchange, destination) else {
            return told.map(|told| entry(destination, told.ssids, Announcement::Withdrawal));
        };
        let heard = exchange.heard.get(&destination).map(|route| route.cost);
        let compared_with = heard.or(told.map(|told| told.figure.0));
        let improves = !self.is_held_down(destination)
            && compared_with.is_none_or(|cost| offer.sum.is_a_quarter_better_than(cost));
        let figure = offer.sum.figure();
        let send = match told {
            None => improves && permits.new_routes && !exchange.paused,
            Some(told) => {
                let at_once = offer.sum.is_over(told.figure.0.get())
                    || offer.ssids != told.ssids
                    || told.asked_again;
                at_once || (figure < told.figure && improves && permits.lower_costs)
            }
        };
        send.then(|| entry(destination, offer.ssids, Announcement::Cost(figure.0)))
    }

    fn offer(
        &self,
        neighbor: station::Id,
        exchange: &Exchange,
        destination: station::Id,
    ) -> Option<Offer> {
        let route = self.routes.get(&destination)?;
        let link = exchange.heard.get(&neighbor)?;
        let sum = Sum::of(route.cost, link.cost);
        let may_be_announced = route.via != neighbor
            && !self.own_addresses.contains(&destination)
            && !sum.is_over(exchange.ceiling);
        may_be_announced.then_some(Offer { ssids: route.ssids, sum })
    }

    fn refuse(&mut self) {
        self.refused = true;
        let after_refusal = self.now + CEILING_INTERVAL_AFTER_REFUSAL;
        self.ceiling_changes_at = self.ceiling_changes_at.min(after_refusal);
    }

    fn change_ceiling(&mut self) {
        self.ceiling = self.next_ceiling();
        self.ceiling_changes_at = self.now + CEILING_INTERVAL;
        if std::mem::take(&mut self.refused) {
            let exchanges = self.neighbors.iter_mut().filter_map(|known| known.exchange.as_mut());
            exchanges.for_each(|exchange| exchange.ask_again = true);
        }
    }

    fn next_ceiling(&self) -> u32 {
        let held = self.routes.len();
        if held > LOWER_CEILING_ABOVE {
            let costs = self.routes.values().map(|route| route.cost.get());
            let dearest = costs.max().unwrap_or(self.ceiling);
            let from = self.ceiling.min(dearest);
            (from - from / 8).max(LOWEST_CEILING)
        } else if held < RAISE_CEILING_BELOW {
            (self.ceiling + self.ceiling / 16 + 1).min(HIGHEST_CEILING)
        } else {
            self.ceiling
        }
    }
}

#[derive(Debug, Clone)]
struct Neighbor {
    address: station::Id,
    exchange: Option<Exchange>,
}

#[derive(Debug, Clone)]
struct Exchange {
    ssids: SsidRange,
    heard: BTreeMap<station::Id, Route>,
    told: BTreeMap<station::Id, Told>,
    ceiling: u32,
    paused: bool,
    ceiling_told: u32,
    ask_again: bool,
}

impl Exchange {
    fn new(ssids: SsidRange) -> Self {
        Self {
            ssids,
            heard: BTreeMap::new(),
            told: BTreeMap::new(),
            ceiling: HIGHEST_CEILING,
            paused: false,
            ceiling_told: HIGHEST_CEILING,
            ask_again: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Told {
    ssids: SsidRange,
    figure: Figure,
    asked_again: bool,
}

#[derive(Debug, Clone, Copy)]
struct Offer {
    ssids: SsidRange,
    sum: Sum,
}

#[derive(Debug, Clone, Copy)]
struct Sum(NonZeroU32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Figure(NonZeroU32);

impl Sum {
    fn of(route: NonZeroU32, link: NonZeroU32) -> Self {
        Self(route.saturating_add(link.get()).saturating_add(1))
    }

    fn is_over(self, cost: u32) -> bool {
        self.0.get() > cost
    }

    fn figure(self) -> Figure {
        Figure(self.0.saturating_add(self.0.get() / 8))
    }

    fn is_a_quarter_better_than(self, cost: NonZeroU32) -> bool {
        self.0.saturating_add(self.0.get() / 4) < cost
    }
}

fn lowest_address(entry: &Entry) -> station::Id {
    station::Id::new(entry.callsign, entry.ssids.lowest())
}

fn entry(destination: station::Id, ssids: SsidRange, announcement: Announcement) -> Entry {
    Entry { callsign: destination.callsign(), ssids, announcement }
}

#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod tests;
