// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, HashMap};

use jiff::Timestamp;
use messagesd_client::traffic::{
    Act, Backlog, Claim, Claims, Handled, Kind, Period, Radiogram, Refused, Report, Step, Tally,
};
use urf::station::Callsign;
use urf_mail::message;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct State {
    pub claim: Option<Claim>,
    pub last: Option<Kind>,
    pub done: bool,
}

impl State {
    pub fn after<'a>(steps: impl IntoIterator<Item = &'a Step>) -> Self {
        steps.into_iter().fold(Self::default(), Self::then)
    }

    fn then(self, step: &Step) -> Self {
        match &step.act {
            Act::Tagged | Act::Untagged => Self::default(),
            Act::Claimed => {
                Self { claim: Some(Claim { by: step.handler, since: step.at }), ..self }
            }
            Act::Unclaimed => Self { claim: None, ..self },
            Act::Disposed(disposition) => Self { last: Some(disposition.kind), ..self },
            Act::Done => Self { claim: None, done: true, ..self },
        }
    }

    fn claimed_by_another(&self, handler: &Callsign) -> Option<Callsign> {
        self.claim.map(|claim| claim.by).filter(|by| by != handler)
    }

    fn claimed(&self) -> Result<Callsign, Refused> {
        match self.claim {
            Some(claim) => Ok(claim.by),
            None if self.done => Err(Refused::Done),
            None => Err(Refused::NotClaimed),
        }
    }

    fn claimed_by(&self, handler: &Callsign) -> Result<(), Refused> {
        let by = self.claimed()?;
        if by == *handler { Ok(()) } else { Err(Refused::ClaimedBy(by)) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Handler {
    pub callsign: Callsign,
    pub sysop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Standing {
    pub radiogram: bool,
    pub waiting: bool,
    pub state: State,
}

pub(crate) fn permit(handler: &Handler, act: &Act, on: &Standing) -> Result<(), Refused> {
    let Standing { radiogram, waiting, state } = on;
    match (act, radiogram) {
        (Act::Tagged, true) => Err(Refused::TaggedAlready),
        (Act::Tagged, false) => Ok(()),
        (_, false) => Err(Refused::NotARadiogram),
        (Act::Untagged, true) => match state.claimed_by_another(&handler.callsign) {
            Some(by) if !handler.sysop => Err(Refused::ClaimedBy(by)),
            _ => Ok(()),
        },
        (Act::Claimed, true) => match state {
            State { done: true, .. } => Err(Refused::Done),
            State { claim: Some(claim), .. } => Err(Refused::ClaimedBy(claim.by)),
            _ if !waiting => Err(Refused::NotWaiting),
            _ => Ok(()),
        },
        (Act::Unclaimed, true) if handler.sysop => state.claimed().map(drop),
        (Act::Unclaimed | Act::Disposed(_), true) => state.claimed_by(&handler.callsign),
        (Act::Done, true) => {
            state.claimed_by(&handler.callsign)?;
            state.last.map(drop).ok_or(Refused::NoDisposition)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Arrival {
    pub created: Timestamp,
    pub forwarded_at: Option<Timestamp>,
}

pub(crate) fn report(
    waiting: &[Radiogram],
    arrivals: &[Arrival],
    steps: &[(message::Id, Step)],
    period: Period,
) -> Report {
    let within = |at: &Timestamp| period.contains(*at);
    let (done, handlers) = worked(steps, period);
    let (unclaimed, claims) = held(waiting);
    Report {
        unclaimed,
        claims,
        period,
        received: arrivals.iter().filter(|arrival| within(&arrival.created)).count(),
        forwarded: arrivals
            .iter()
            .filter_map(|arrival| arrival.forwarded_at)
            .filter(within)
            .count(),
        done,
        handlers,
    }
}

fn held(waiting: &[Radiogram]) -> (Option<Backlog>, Vec<Claims>) {
    let mut holders: BTreeMap<Option<Callsign>, Backlog> = BTreeMap::new();
    for Radiogram { entry, claim, .. } in waiting {
        let created = entry.header.created;
        let holder = holders
            .entry(claim.map(|claim| claim.by))
            .or_insert(Backlog { count: 0, oldest: created });
        holder.count += 1;
        holder.oldest = holder.oldest.min(created);
    }
    let unclaimed = holders.remove(&None);
    let claims = holders
        .into_iter()
        .filter_map(|(handler, backlog)| Some(Claims { handler: handler?, backlog }))
        .collect();
    (unclaimed, claims)
}

fn worked(steps: &[(message::Id, Step)], period: Period) -> (Tally, Vec<Handled>) {
    let mut states: HashMap<message::Id, State> = HashMap::new();
    let mut handlers: BTreeMap<Callsign, Handled> = BTreeMap::new();
    let mut done = Tally::default();
    for (id, step) in steps {
        let state = states.entry(*id).or_default();
        *state = state.then(step);
        if !period.contains(step.at) || matches!(step.act, Act::Tagged | Act::Untagged) {
            continue;
        }
        let handler = handlers.entry(step.handler).or_insert(Handled {
            handler: step.handler,
            claimed: 0,
            unclaimed: 0,
            done: 0,
            noted: Tally::default(),
        });
        match &step.act {
            Act::Tagged | Act::Untagged => {}
            Act::Claimed => handler.claimed += 1,
            Act::Unclaimed => handler.unclaimed += 1,
            Act::Disposed(disposition) => handler.noted.note(disposition.kind),
            Act::Done => {
                handler.done += 1;
                state.last.into_iter().for_each(|last| done.note(last));
            }
        }
    }
    (done, handlers.into_values().collect())
}

#[cfg(test)]
mod tests;
