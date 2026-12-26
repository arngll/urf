// SPDX-License-Identifier: ISC

use messages_api::v1;
use urf::packet::wire::{Malformed, moment};
use urf::time;

use super::{count, read_callsign, read_count, read_date};
use crate::traffic::{
    Act, Backlog, Claim, Claims, Disposition, Handled, Kind, Period, Radiogram, Report, Step, Tally,
};

fn kind(kind: Kind) -> v1::DispositionKind {
    match kind {
        Kind::Delivered => v1::DispositionKind::Delivered,
        Kind::Forwarded => v1::DispositionKind::Forwarded,
        Kind::Rejected => v1::DispositionKind::Rejected,
        Kind::Returned => v1::DispositionKind::Returned,
    }
}

fn read_kind(kind: v1::DispositionKind) -> Result<Kind, Malformed> {
    match kind {
        v1::DispositionKind::Unspecified => Err(Malformed::absent("kind")),
        v1::DispositionKind::Delivered => Ok(Kind::Delivered),
        v1::DispositionKind::Forwarded => Ok(Kind::Forwarded),
        v1::DispositionKind::Rejected => Ok(Kind::Rejected),
        v1::DispositionKind::Returned => Ok(Kind::Returned),
    }
}

pub fn act(act: &Act) -> v1::Act {
    use v1::act::Act as Wire;
    let act = match act {
        Act::Tagged => Wire::Tagged(v1::Tagged {}),
        Act::Untagged => Wire::Untagged(v1::Untagged {}),
        Act::Claimed => Wire::Claimed(v1::Claimed {}),
        Act::Unclaimed => Wire::Unclaimed(v1::Unclaimed {}),
        Act::Disposed(Disposition { kind: of, line }) => {
            Wire::Disposed(v1::Disposed { kind: kind(*of).into(), line: line.to_string() })
        }
        Act::Done => Wire::Done(v1::Done {}),
    };
    v1::Act { act: Some(act) }
}

pub fn read_act(act: Option<v1::Act>) -> Result<Act, Malformed> {
    use v1::act::Act as Wire;
    Ok(match act.and_then(|act| act.act).ok_or_else(|| Malformed::absent("act"))? {
        Wire::Tagged(v1::Tagged {}) => Act::Tagged,
        Wire::Untagged(v1::Untagged {}) => Act::Untagged,
        Wire::Claimed(v1::Claimed {}) => Act::Claimed,
        Wire::Unclaimed(v1::Unclaimed {}) => Act::Unclaimed,
        Wire::Disposed(disposed) => Act::Disposed(Disposition {
            kind: read_kind(disposed.kind()).map_err(|e| e.within("act.disposed"))?,
            line: disposed
                .line
                .parse()
                .map_err(|_| Malformed::new("act.disposed.line", "is not a line of text"))?,
        }),
        Wire::Done(v1::Done {}) => Act::Done,
    })
}

pub fn step(step: &Step) -> v1::Step {
    v1::Step {
        at: Some(time::wire_timestamp(step.at)),
        handler: step.handler.to_string(),
        act: Some(act(&step.act)),
    }
}

pub(crate) fn read_step(step: v1::Step) -> Result<Step, Malformed> {
    Ok(Step {
        at: moment("at", step.at)?,
        handler: read_callsign("handler", &step.handler)?,
        act: read_act(step.act)?,
    })
}

pub fn radiogram(radiogram: &Radiogram) -> v1::Radiogram {
    v1::Radiogram {
        entry: Some(super::entry(&radiogram.entry)),
        claim: radiogram.claim.map(|Claim { by, since }| v1::Claim {
            handler: by.to_string(),
            since: Some(time::wire_timestamp(since)),
        }),
        last: radiogram.last.map(|last| kind(last).into()),
    }
}

fn read_claim(claim: &v1::Claim) -> Result<Claim, Malformed> {
    Ok(Claim {
        by: read_callsign("claim.handler", &claim.handler)?,
        since: moment("claim.since", claim.since)?,
    })
}

pub(crate) fn read_radiogram(radiogram: v1::Radiogram) -> Result<Radiogram, Malformed> {
    let last = radiogram.last.is_some().then(|| radiogram.last());
    let entry = radiogram.entry.ok_or_else(|| Malformed::absent("entry"))?;
    Ok(Radiogram {
        entry: super::read_entry(entry)?,
        claim: radiogram.claim.as_ref().map(read_claim).transpose()?,
        last: last.map(read_kind).transpose()?,
    })
}

pub fn period(period: Period) -> v1::Period {
    v1::Period { first: Some(super::date(period.first())), last: Some(super::date(period.last())) }
}

pub fn read_period(period: Option<v1::Period>) -> Result<Period, Malformed> {
    let v1::Period { first, last } = period.ok_or_else(|| Malformed::absent("period"))?;
    let first = read_date("period.first", first.ok_or_else(|| Malformed::absent("period.first"))?)?;
    let last = read_date("period.last", last.ok_or_else(|| Malformed::absent("period.last"))?)?;
    Period::new(first, last)
        .ok_or_else(|| Malformed::new("period", format!("{first} to {last} runs backwards")))
}

fn backlog(backlog: Backlog) -> v1::Backlog {
    v1::Backlog { count: count(backlog.count), oldest: Some(time::wire_timestamp(backlog.oldest)) }
}

fn read_backlog(backlog: v1::Backlog) -> Result<Backlog, Malformed> {
    Ok(Backlog {
        count: read_count("count", backlog.count)?,
        oldest: moment("oldest", backlog.oldest)?,
    })
}

fn tally(tally: Tally) -> v1::Tally {
    v1::Tally {
        delivered: count(tally.delivered),
        forwarded: count(tally.forwarded),
        rejected: count(tally.rejected),
        returned: count(tally.returned),
    }
}

fn read_tally(tally: Option<v1::Tally>) -> Result<Tally, Malformed> {
    let tally = tally.ok_or_else(|| Malformed::absent("tally"))?;
    Ok(Tally {
        delivered: read_count("tally.delivered", tally.delivered)?,
        forwarded: read_count("tally.forwarded", tally.forwarded)?,
        rejected: read_count("tally.rejected", tally.rejected)?,
        returned: read_count("tally.returned", tally.returned)?,
    })
}

fn claims(claims: &Claims) -> v1::HandlerClaims {
    v1::HandlerClaims {
        handler: claims.handler.to_string(),
        backlog: Some(backlog(claims.backlog)),
    }
}

fn read_claims(claims: v1::HandlerClaims) -> Result<Claims, Malformed> {
    let v1::HandlerClaims { handler, backlog } = claims;
    let backlog = backlog.ok_or_else(|| Malformed::absent("claims.backlog"))?;
    Ok(Claims {
        handler: read_callsign("claims.handler", &handler)?,
        backlog: read_backlog(backlog).map_err(|e| e.within("claims.backlog"))?,
    })
}

fn handled(handled: &Handled) -> v1::HandlerWork {
    v1::HandlerWork {
        handler: handled.handler.to_string(),
        claimed: count(handled.claimed),
        unclaimed: count(handled.unclaimed),
        done: count(handled.done),
        noted: Some(tally(handled.noted)),
    }
}

fn read_handled(work: v1::HandlerWork) -> Result<Handled, Malformed> {
    let v1::HandlerWork { handler, claimed, unclaimed, done, noted } = work;
    Ok(Handled {
        handler: read_callsign("handlers.handler", &handler)?,
        claimed: read_count("handlers.claimed", claimed)?,
        unclaimed: read_count("handlers.unclaimed", unclaimed)?,
        done: read_count("handlers.done", done)?,
        noted: read_tally(noted)?,
    })
}

pub fn report(report: &Report) -> v1::MakeReportReply {
    v1::MakeReportReply {
        unclaimed: report.unclaimed.map(backlog),
        claims: report.claims.iter().map(claims).collect(),
        period: Some(period(report.period)),
        received: count(report.received),
        forwarded: count(report.forwarded),
        done: Some(tally(report.done)),
        handlers: report.handlers.iter().map(handled).collect(),
    }
}

pub(crate) fn read_report(report: v1::MakeReportReply) -> Result<Report, Malformed> {
    Ok(Report {
        unclaimed: report
            .unclaimed
            .map(read_backlog)
            .transpose()
            .map_err(|e| e.within("unclaimed"))?,
        claims: report.claims.into_iter().map(read_claims).collect::<Result<_, _>>()?,
        period: read_period(report.period)?,
        received: read_count("received", report.received)?,
        forwarded: read_count("forwarded", report.forwarded)?,
        done: read_tally(report.done)?,
        handlers: report.handlers.into_iter().map(read_handled).collect::<Result<_, _>>()?,
    })
}

#[cfg(test)]
mod tests;
