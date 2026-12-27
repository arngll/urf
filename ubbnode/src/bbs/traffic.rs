// SPDX-License-Identifier: ISC

use std::fmt::Write as _;

use async_trait::async_trait;
use bstr::BString;
use jiff::Timestamp;
use messagesd_client::message::Requester;
use messagesd_client::traffic::{
    Act, Age, Backlog, Claims, Disposition, Handled, Kind, Line, Period, Radiogram, Report, Step,
    Tally,
};
use messagesd_client::{Error, Refusal};
use urf::station;
use urf_mail::message;
use urf_mail::message::Selection;
use urf_mail::octets;

use super::commands::{calendar, date, each_chosen, store_error};
use super::format::{Command, refused, said_of};
use super::session::Bbs;
use crate::command::eval::Commands;
use crate::command::eval::Evaluated;
use crate::definitions::Binding;
use crate::definitions::DateSpec;
use crate::definitions::Diagnostic;
use crate::definitions::Invocation;
use crate::definitions::ValueType;
use crate::definitions::bind::Bound;
use crate::definitions::bind::Reads;
use crate::definitions::bind::Signature;
use crate::definitions::parsed_once;
use crate::session::State;

pub(crate) const DEFINITIONS: &str = include_str!("definitions/traffic.kdl");

parsed_once! { pub(crate) fn definitions() -> Binding<TrafficCommands> = DEFINITIONS; }

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TrafficCommands {
    Queue,
    Record { which: Vec<Selection>, act: Act },
    Report { first: Option<DateSpec>, last: Option<DateSpec> },
}

const WHICH: &[Reads] = &[Reads::required("which", ValueType::MsgList)];
const WHICH_AND_LINE: &[Reads] =
    &[Reads::required("which", ValueType::MsgList), Reads::required("line", ValueType::Text)];

const SIGNATURES: &[Signature] = &[
    Signature { operation: "queue", params: &[], quals: &[] },
    Signature { operation: "claim", params: WHICH, quals: &[] },
    Signature { operation: "unclaim", params: WHICH, quals: &[] },
    Signature { operation: "delivered", params: WHICH_AND_LINE, quals: &[] },
    Signature { operation: "forwarded", params: WHICH_AND_LINE, quals: &[] },
    Signature { operation: "rejected", params: WHICH_AND_LINE, quals: &[] },
    Signature { operation: "returned", params: WHICH_AND_LINE, quals: &[] },
    Signature { operation: "done", params: WHICH, quals: &[] },
    Signature { operation: "radiogram", params: WHICH, quals: &[] },
    Signature { operation: "unradiogram", params: WHICH, quals: &[] },
    Signature {
        operation: "report",
        params: &[
            Reads::optional("first", ValueType::Date),
            Reads::optional("last", ValueType::Date),
        ],
        quals: &[],
    },
];

fn record(bound: &Invocation<'_>, act: Act) -> Result<TrafficCommands, Diagnostic> {
    Ok(TrafficCommands::Record { which: bound.msg_lists("which")?, act })
}

fn disposed(bound: &Invocation<'_>, kind: Kind) -> Result<TrafficCommands, Diagnostic> {
    let text = bound.text("line")?;
    let line = Line::parse(&text).map_err(|_| Diagnostic::BadValue {
        verb: bound.verb.name.clone(),
        place: "line".to_owned(),
        expected: "one line of text".to_owned(),
        got: with_controls_escaped(&text),
    })?;
    let which = vec![bound.msg_list("which")?];
    Ok(TrafficCommands::Record { which, act: Act::Disposed(Disposition { kind, line }) })
}

fn with_controls_escaped(text: &[u8]) -> BString {
    let mut out = Vec::with_capacity(text.len());
    for octet in text {
        if octet.is_ascii_control() {
            out.extend(octet.escape_ascii());
        } else {
            out.push(*octet);
        }
    }
    out.into()
}

fn date_opt(bound: &Invocation<'_>, name: &str) -> Result<Option<DateSpec>, Diagnostic> {
    bound.param(name)?.map(|_| date(bound, name)).transpose()
}

impl Bound for TrafficCommands {
    const NAME: &'static str = "TrafficCommands";

    fn signatures() -> &'static [Signature] {
        SIGNATURES
    }

    fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
        match operation {
            "queue" => Ok(Self::Queue),
            "claim" => record(bound, Act::Claimed),
            "unclaim" => record(bound, Act::Unclaimed),
            "delivered" => disposed(bound, Kind::Delivered),
            "forwarded" => disposed(bound, Kind::Forwarded),
            "rejected" => disposed(bound, Kind::Rejected),
            "returned" => disposed(bound, Kind::Returned),
            "done" => record(bound, Act::Done),
            "radiogram" => record(bound, Act::Tagged),
            "unradiogram" => record(bound, Act::Untagged),
            "report" => Ok(Self::Report {
                first: date_opt(bound, "first")?,
                last: date_opt(bound, "last")?,
            }),
            other => Err(Diagnostic::unknown(other)),
        }
    }
}

fn period(
    bbs: &Bbs,
    first: Option<DateSpec>,
    last: Option<DateSpec>,
) -> Result<Option<Period>, Diagnostic> {
    let named = |day: DateSpec, place| calendar(bbs, "REPORT", place, day);
    let last = last.map_or(Ok(bbs.today()), |last| named(last, "last"))?;
    match first {
        Some(first) => Ok(Period::new(named(first, "first")?, last)),
        None => Ok(Some(Period::month_to(last))),
    }
}

#[async_trait]
impl Commands for TrafficCommands {
    type Context = Bbs;

    async fn run(
        self,
        bbs: &mut Self::Context,
        state: &mut State,
    ) -> Result<Evaluated, Diagnostic> {
        let bbs = &*bbs;
        let traffic = &bbs.traffic;
        match self {
            Self::Queue => {
                let waiting = traffic.waiting().await.map_err(|e| store_error(&e))?;
                Ok(Evaluated::text(format_queue(waiting, bbs.user(), bbs.now())))
            }
            Self::Record { which, act } => {
                let requester = bbs.requester(state.proven);
                let act = &act;
                each_chosen(bbs, &which, requester, |name| async move {
                    format_recorded(traffic.record(name.clone(), act, requester).await, act, &name)
                })
                .await
            }
            Self::Report { first, last } => {
                let Some(period) = period(bbs, first, last)? else {
                    return Ok(Evaluated::text("The first day is after the last.\n"));
                };
                let report = traffic.report(period).await.map_err(|e| store_error(&e))?;
                Ok(Evaluated::text(format_report(&report, bbs.now())))
            }
        }
    }
}

fn format_recorded(
    recorded: Result<(), Error>,
    act: &Act,
    name: &message::Name,
) -> Result<BString, Diagnostic> {
    Ok(match recorded {
        Ok(()) => match act {
            Act::Tagged => said_of(name, "tagged as a radiogram."),
            Act::Untagged => said_of(name, "is no longer tagged as a radiogram."),
            Act::Claimed => said_of(name, "claimed."),
            Act::Unclaimed => said_of(name, "unclaimed."),
            Act::Disposed(Disposition { kind, .. }) => said_of(name, &format!("noted as {kind}.")),
            Act::Done => said_of(name, "done."),
        },
        Err(why) => return refused(&why, Command::Traffic(name)),
    })
}

fn format_queue(mut waiting: Vec<Radiogram>, user: &station::Callsign, now: Timestamp) -> BString {
    if waiting.is_empty() {
        return "No radiogram waits for a handler.\n".into();
    }
    waiting.sort_by_key(|radiogram| radiogram.claim.is_none_or(|claim| claim.by != *user));
    let line = |Radiogram { entry, claim, last }: &Radiogram| {
        let columns = format!(
            " {:>4} {:<10} {:>4} {:<9} ",
            Age::of(entry.header.created, now),
            claim.map_or("-".to_owned(), |claim| claim.by.to_string()),
            claim.map_or("-".to_owned(), |claim| Age::of(claim.since, now).to_string()),
            last.map_or("-".to_owned(), |last| last.to_string()),
        );
        let name = octets::padded(entry.name.to_bstring().as_ref(), 12);
        let subject = octets::cut(&entry.header.subject, 36);
        bstr::concat([&name[..], columns.as_bytes(), subject, b"\n"]).into()
    };
    let headings = "Radiogram     Age Claimed by  For Last      Subject\n";
    let lines: Vec<BString> =
        std::iter::once(headings.into()).chain(waiting.iter().map(line)).collect();
    bstr::concat(lines).into()
}

pub(super) async fn steps_taken(
    bbs: &Bbs,
    name: &message::Name,
    requester: Requester,
) -> Result<BString, Diagnostic> {
    match bbs.traffic.steps(name.clone(), requester).await {
        Ok(steps) => Ok(format_steps(&steps)),
        Err(Error::Refused(Refusal::NotAHandler)) => Ok(BString::default()),
        Err(e) => Err(store_error(&e)),
    }
}

fn format_steps(steps: &[Step]) -> BString {
    if steps.is_empty() {
        return BString::default();
    }
    let line = |Step { at, handler, act }: &Step| {
        let taken = match act {
            Act::Tagged => "tagged".into(),
            Act::Untagged => "untagged".into(),
            Act::Claimed => "claimed".into(),
            Act::Unclaimed => "unclaimed".into(),
            Act::Disposed(Disposition { kind, line }) => {
                octets::between(&format!("{kind}: "), line.as_bstr(), "")
            }
            Act::Done => "done".into(),
        };
        let begun = format!("  {} {handler} ", at.strftime("%Y-%m-%d %H:%MZ"));
        octets::between(&begun, taken, "\n")
    };
    bstr::concat(std::iter::once("\nSteps taken:\n".into()).chain(steps.iter().map(line))).into()
}

fn format_report(report: &Report, now: Timestamp) -> String {
    let Report { unclaimed, claims, period, received, forwarded, done, handlers } = report;
    let mut out =
        format!("Traffic from {} to {} UTC\nWaiting now:\n", period.first(), period.last());
    let mut waits = |whose: &str, Backlog { count, oldest }: &Backlog| {
        let _ = writeln!(out, "  {whose:<16} {count}, the oldest {}", Age::of(*oldest, now));
    };
    if let Some(unclaimed) = unclaimed {
        waits("Unclaimed", unclaimed);
    }
    for Claims { handler, backlog } in claims {
        waits(handler.as_str(), backlog);
    }
    if unclaimed.is_none() && claims.is_empty() {
        out.push_str("  None\n");
    }
    let Tally { delivered, forwarded: passed_on, rejected, returned } = done;
    let _ = writeln!(
        out,
        "In the period:\n  {:<16} {received}\n  {:<16} {forwarded}\n  {:<16} {}: \
         {delivered} delivered, {passed_on} forwarded, {rejected} rejected, {returned} returned",
        "Received",
        "To partners",
        "Done",
        done.total(),
    );
    out.push_str(&format_handlers(handlers));
    out
}

fn format_handlers(handlers: &[Handled]) -> String {
    if handlers.is_empty() {
        return "No handler took a step in the period.\n".to_owned();
    }
    let mut out =
        String::from("Handler    Claimed Unclaimed Done Delivered Forwarded Rejected Returned\n");
    for Handled { handler, claimed, unclaimed, done, noted } in handlers {
        let _ = writeln!(
            out,
            "{:<10} {claimed:>7} {unclaimed:>9} {done:>4} {:>9} {:>9} {:>8} {:>8}",
            handler.as_str(),
            noted.delivered,
            noted.forwarded,
            noted.rejected,
            noted.returned,
        );
    }
    out
}
