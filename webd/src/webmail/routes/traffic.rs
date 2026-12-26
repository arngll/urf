// SPDX-License-Identifier: ISC

use axum::extract::{Query, State};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use maud::{Html, html};
use messagesd_client::traffic::{Age, Backlog, Claims, Handled, Period, Report, Tally};

use super::{Error, Mailbox, WebMailState};
use crate::webmail::pages;

#[derive(serde::Deserialize)]
pub(super) struct Days {
    #[serde(default)]
    first: String,
    #[serde(default)]
    last: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
enum NotAPeriod {
    #[error("\"{0}\" is not a date")]
    NotADate(String),
    #[error("The first day is after the last")]
    Backwards,
}

fn day(text: &str) -> Result<Option<Date>, NotAPeriod> {
    if text.is_empty() {
        return Ok(None);
    }
    text.parse().map(Some).map_err(|_| NotAPeriod::NotADate(text.to_owned()))
}

impl Days {
    fn period(&self, today: Date) -> Result<Period, NotAPeriod> {
        let last = day(&self.last)?.unwrap_or(today);
        match day(&self.first)? {
            Some(first) => Period::new(first, last).ok_or(NotAPeriod::Backwards),
            None => Ok(Period::month_to(last)),
        }
    }
}

pub(super) async fn handle_report(
    State(state): State<WebMailState>,
    _caller: Mailbox,
    Query(days): Query<Days>,
) -> Result<Html, Error> {
    let now = state.clock.now();
    let period = match days.period(now.to_zoned_datetime(TimeZone::UTC).date()) {
        Ok(period) => period,
        Err(why) => return Ok(pages::page_error(&state.node_id, &why.to_string())),
    };
    let report = state.traffic.report(period).await?;
    Ok(pages::page("Traffic", &state.node_id, &body(&report, now)))
}

fn body(report: &Report, now: Timestamp) -> Html {
    let Report { unclaimed, claims, period, received, forwarded, done, handlers } = report;
    html! {
        h2 { "Traffic" }
        form method="GET" action="/webmail/traffic" {
            label { "First day:" }
            input type="date" name="first" value=(period.first());
            label { "Last day:" }
            input type="date" name="last" value=(period.last());
            br;
            input type="submit" value="Show";
        }
        h3 { "Waiting now" }
        (waiting(unclaimed.as_ref(), claims, now))
        h3 { "From " (period.first()) " to " (period.last()) " UTC" }
        (station(*received, *forwarded, *done))
        (handled(handlers))
    }
}

fn waiting(unclaimed: Option<&Backlog>, claims: &[Claims], now: Timestamp) -> Html {
    let row = |whose: &str, Backlog { count, oldest }: &Backlog| {
        html! { tr { td { (whose) } td { (count) } td { (Age::of(*oldest, now)) } } }
    };
    html! {
        @if unclaimed.is_none() && claims.is_empty() {
            p { "No radiogram waits for a handler." }
        } @else {
            table {
                tr { th { "Claimed by" } th { "Radiograms" } th { "Oldest" } }
                @if let Some(unclaimed) = unclaimed { (row("Nobody", unclaimed)) }
                @for Claims { handler, backlog } in claims { (row(handler.as_str(), backlog)) }
            }
        }
    }
}

fn station(received: usize, to_partners: usize, done: Tally) -> Html {
    let Tally { delivered, forwarded, rejected, returned } = done;
    html! {
        table {
            tr {
                th { "Received" } th { "To partners" } th { "Done" }
                th { "Delivered" } th { "Forwarded" } th { "Rejected" } th { "Returned" }
            }
            tr {
                td { (received) } td { (to_partners) } td { (done.total()) }
                td { (delivered) } td { (forwarded) } td { (rejected) } td { (returned) }
            }
        }
    }
}

fn handled(handlers: &[Handled]) -> Html {
    html! {
        @if handlers.is_empty() {
            p { "No handler took a step in the period." }
        } @else {
            table {
                tr {
                    th { "Handler" } th { "Claimed" } th { "Unclaimed" } th { "Done" }
                    th { "Delivered" } th { "Forwarded" } th { "Rejected" } th { "Returned" }
                }
                @for Handled { handler, claimed, unclaimed, done, noted } in handlers {
                    tr {
                        td { (handler) } td { (claimed) } td { (unclaimed) } td { (done) }
                        td { (noted.delivered) } td { (noted.forwarded) }
                        td { (noted.rejected) } td { (noted.returned) }
                    }
                }
            }
        }
    }
}
