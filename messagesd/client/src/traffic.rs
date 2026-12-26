// SPDX-License-Identifier: ISC

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use messages_api::v1;
use messages_api::v1::traffic_client::TrafficClient;
use tonic::transport::Channel;
use urf::calls::{Calls, Service};
use urf::station::Callsign;
use urf_mail::message;

use crate::Error;
use crate::message::{Reference, Requester};
use crate::wire;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, strum::Display, strum::EnumString,
)]
#[strum(serialize_all = "lowercase")]
pub enum Kind {
    Delivered,
    Forwarded,
    Rejected,
    Returned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a disposition has one line of text, which is not empty")]
pub struct NotALine;

impl std::str::FromStr for Line {
    type Err = NotALine;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        if text.is_empty() || text.contains(char::is_control) {
            return Err(NotALine);
        }
        Ok(Self(text.to_owned()))
    }
}

impl Line {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disposition {
    pub kind: Kind,
    pub line: Line,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Tagged,
    Untagged,
    Claimed,
    Unclaimed,
    Disposed(Disposition),
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub at: Timestamp,
    pub handler: Callsign,
    pub act: Act,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Claim {
    pub by: Callsign,
    pub since: Timestamp,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Radiogram {
    pub entry: message::Entry,
    pub claim: Option<Claim>,
    pub last: Option<Kind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("is a radiogram already")]
    TaggedAlready,
    #[error("is not a radiogram")]
    NotARadiogram,
    #[error("is not waiting here for a handler")]
    NotWaiting,
    #[error("is claimed by {0}")]
    ClaimedBy(Callsign),
    #[error("is not claimed")]
    NotClaimed,
    #[error("has no disposition yet")]
    NoDisposition,
    #[error("is done")]
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    first: Date,
    last: Date,
}

impl Period {
    pub fn new(first: Date, last: Date) -> Option<Self> {
        (first <= last).then_some(Self { first, last })
    }

    pub fn month_to(last: Date) -> Self {
        Self { first: last.first_of_month(), last }
    }

    pub fn first(self) -> Date {
        self.first
    }

    pub fn last(self) -> Date {
        self.last
    }

    pub fn contains(self, at: Timestamp) -> bool {
        (self.first..=self.last).contains(&at.to_zoned_datetime(TimeZone::UTC).date())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    pub delivered: usize,
    pub forwarded: usize,
    pub rejected: usize,
    pub returned: usize,
}

impl Tally {
    pub fn note(&mut self, kind: Kind) {
        *match kind {
            Kind::Delivered => &mut self.delivered,
            Kind::Forwarded => &mut self.forwarded,
            Kind::Rejected => &mut self.rejected,
            Kind::Returned => &mut self.returned,
        } += 1;
    }

    pub fn total(self) -> usize {
        self.delivered + self.forwarded + self.rejected + self.returned
    }
}

impl FromIterator<Kind> for Tally {
    fn from_iter<T: IntoIterator<Item = Kind>>(noted: T) -> Self {
        let mut tally = Self::default();
        noted.into_iter().for_each(|kind| tally.note(kind));
        tally
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backlog {
    pub count: usize,
    pub oldest: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Age(SignedDuration);

impl Age {
    pub fn of(since: Timestamp, now: Timestamp) -> Self {
        Self(now.duration_since(since).max(SignedDuration::ZERO))
    }
}

impl std::fmt::Display for Age {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (minutes, hours) = (self.0.as_mins(), self.0.as_hours());
        f.pad(&match hours {
            0 => format!("{minutes}m"),
            1..48 => format!("{hours}h"),
            _ => format!("{}d", hours / 24),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Claims {
    pub handler: Callsign,
    pub backlog: Backlog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handled {
    pub handler: Callsign,
    pub claimed: usize,
    pub unclaimed: usize,
    pub done: usize,
    pub noted: Tally,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub unclaimed: Option<Backlog>,
    pub claims: Vec<Claims>,
    pub period: Period,
    pub received: usize,
    pub forwarded: usize,
    pub done: Tally,
    pub handlers: Vec<Handled>,
}

#[derive(Clone)]
pub struct Handle {
    traffic: Service<TrafficClient<Channel>, Error>,
}

impl Handle {
    pub(crate) fn new(calls: Calls) -> Self {
        let client = TrafficClient::new(calls.channel()).max_decoding_message_size(usize::MAX);
        Self { traffic: Service::new(calls, client, wire::failed) }
    }

    pub async fn record(
        &self,
        which: impl Into<Reference>,
        act: &Act,
        requester: Requester,
    ) -> Result<(), Error> {
        let request = v1::RecordActRequest {
            message: Some(wire::reference(&which.into())),
            act: Some(wire::traffic::act(act)),
            requester: Some(wire::requester(requester)),
        };
        self.traffic
            .ask(|mut client| async move { client.record_act(request).await })
            .await
            .map(drop)
    }

    pub async fn waiting(&self) -> Result<Vec<Radiogram>, Error> {
        let request = v1::ListWaitingRequest {};
        let reply = self
            .traffic
            .ask(|mut client| async move { client.list_waiting(request).await })
            .await?;
        let radiograms = reply.radiograms.into_iter().map(wire::traffic::read_radiogram);
        wire::replied(radiograms.collect())
    }

    pub async fn steps(
        &self,
        which: impl Into<Reference>,
        requester: Requester,
    ) -> Result<Vec<Step>, Error> {
        let request = v1::ListStepsRequest {
            message: Some(wire::reference(&which.into())),
            requester: Some(wire::requester(requester)),
        };
        let reply =
            self.traffic.ask(|mut client| async move { client.list_steps(request).await }).await?;
        wire::replied(reply.steps.into_iter().map(wire::traffic::read_step).collect())
    }

    pub async fn report(&self, period: Period) -> Result<Report, Error> {
        let request = v1::MakeReportRequest { period: Some(wire::traffic::period(period)) };
        let reply =
            self.traffic.ask(|mut client| async move { client.make_report(request).await }).await?;
        wire::replied(wire::traffic::read_report(reply))
    }
}

#[cfg(test)]
mod tests;
