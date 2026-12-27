// SPDX-License-Identifier: ISC

use bytes::Bytes;
use messagesd_client::delivery::Accepted;
use messagesd_client::forward::{Decision, Rejection};
use messagesd_client::message::{MessageContent, Requester, Scope};
use messagesd_client::{Error, Refusal};
use urf::station;
use urf_forward::fbb::proposal::{self, Proposal};
use urf_mail::caller::NotProved;
use urf_mail::message;
use urf_mail::{Caller, Delivery, octets, prefixed};
use userd_client::profile;

use super::BbsConfig;
use crate::mail;
use crate::session::Proven;
use crate::session::mode::MailHandles;

#[derive(Clone)]
pub(crate) struct Bbs {
    /// Callsign of the logged-in user.
    user: station::Callsign,
    pub(super) mail: MailHandles,
    pub(super) traffic: messagesd_client::traffic::Handle,
    pub(super) config: BbsConfig,
}

impl Bbs {
    pub(super) fn new(
        user: station::Callsign,
        mail: MailHandles,
        traffic: messagesd_client::traffic::Handle,
        config: BbsConfig,
    ) -> Self {
        Self { user, mail, traffic, config }
    }

    /// The callsign of the logged-in user.
    pub(super) fn user(&self) -> &station::Callsign {
        &self.user
    }

    pub(super) fn requester(&self, proven: Proven) -> Requester {
        Requester::logged_in(self.user, proven.roles())
    }

    /// The messages that `which` selects from those the user may see, in
    /// the order a listing shows them.  Each call queries the store, so the
    /// result includes changes made since the last command, except that a
    /// listing's messages are the ones it showed.
    pub(super) async fn select(
        &self,
        which: &message::Selection,
        requester: Requester,
    ) -> Result<Vec<message::Entry>, Error> {
        if let message::Selection::Listed(entries) = which {
            return Ok(entries.clone());
        }
        self.mail.messages.select(which, &Scope { requester, killed: which.killed() }).await
    }

    pub(super) async fn name_of(
        &self,
        id: message::Id,
        requester: Requester,
    ) -> Result<Option<message::Name>, Error> {
        let places = self.mail.messages.places(id).await?;
        let open = places.iter().find(|place| place.area.open_to(Some(&self.user)));
        let any = places.first().filter(|_| requester.sees_all());
        Ok(open.or(any).cloned())
    }

    /// Read a message by its name.
    pub(super) async fn read(
        &self,
        name: &message::Name,
        requester: Requester,
    ) -> Result<MessageContent, ServiceError> {
        let content = self.mail.messages.read(name, requester).await?;
        not_killed(name, &content.header)?;
        Ok(content)
    }

    pub(super) async fn header(
        &self,
        name: &message::Name,
        requester: Requester,
    ) -> Result<message::Header, ServiceError> {
        let header = self.mail.messages.get_named(name, requester).await?;
        not_killed(name, &header)?;
        Ok(header)
    }

    pub(super) async fn mark_shown(&self, name: &message::Name, requester: Requester) {
        if let Err(e) = self.mail.messages.mark_shown(name, self.now(), requester).await {
            log::warn!("marking message {name} read by {}: {e}", self.user);
        }
    }

    /// Begin composing a message of the kind and to the destination that
    /// SEND gave.  The subject and body follow line by line.
    pub(super) async fn compose(
        &self,
        caller: Caller,
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<(Composition, Option<Placed>), ServiceError> {
        let (dst, placed) = self.addressed(caller, kind, dst).await?;
        Ok((Composition { kind, dst, subject: None }, placed))
    }

    pub(super) async fn reply_to(
        &self,
        name: &message::Name,
        caller: Caller,
        requester: Requester,
    ) -> Result<(Composition, Option<Placed>), ServiceError> {
        let header = self.header(name, requester).await?;
        let subject = prefixed(&header.subject, "Re:").into();
        let kind = message::Type::Personal;
        let (dst, placed) = self.addressed(caller, kind, (&header.from).into()).await?;
        let composition = Composition { kind, dst, subject: Some(subject) };
        Ok((composition, placed))
    }

    pub(super) async fn copy_to(
        &self,
        name: &message::Name,
        to: &station::Id,
        caller: Caller,
        requester: Requester,
    ) -> Result<(SendResult, Option<Placed>), ServiceError> {
        let MessageContent { header, body, .. } = self.read(name, requester).await?;
        let msg_type = message::Type::Personal;
        let to = message::Destination::Station { to: to.into(), at: None };
        let (dst, placed) = self.addressed(caller, msg_type, to).await?;
        let attachments = self.mail.messages.attachments(&header, requester).await?;
        let copy = Delivery {
            msg_type,
            from: (&self.user).into(),
            dst,
            bid: None,
            subject: header.subject,
            body,
            attachments,
        };
        Ok((self.submit(copy).await?, placed))
    }

    pub(super) async fn addressed(
        &self,
        caller: Caller,
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<(message::Destination, Option<Placed>), ServiceError> {
        let (dst, placed) = self.placed(kind, dst).await?;
        dst.may_be_sent(kind).map_err(Unsent::from)?;
        match &self.config.gateway {
            Some(gateway) => gateway.admits(caller, &dst).map_err(Unsent::from)?,
            None if matches!(dst, message::Destination::Email(_)) => {
                return Err(Unsent::NoGateway.into());
            }
            None => {}
        }
        Ok((dst, placed))
    }

    async fn placed(
        &self,
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<(message::Destination, Option<Placed>), userd_client::Error> {
        let message::Destination::Station { to, at: None } = &dst else { return Ok((dst, None)) };
        let addressee = octets::parse::<station::Id>(to);
        let Some(station) = addressee.filter(|_| kind == message::Type::Personal) else {
            return Ok((dst, None));
        };
        let Some(home) = self.mail.profiles.home_bbs(station.operator()).await? else {
            return Ok((dst, None));
        };
        let placed = Placed { at: home.value, from: home.source };
        let to = to.clone();
        Ok((message::Destination::Station { to, at: Some(placed.at.clone()) }, Some(placed)))
    }

    pub(super) async fn store(
        &self,
        kind: message::Type,
        dst: message::Destination,
        subject: impl Into<message::Subject>,
        body: impl Into<Bytes>,
    ) -> Result<SendResult, Error> {
        self.submit(Delivery {
            msg_type: kind,
            from: (&self.user).into(),
            dst,
            bid: None,
            subject: subject.into(),
            body: body.into(),
            attachments: Vec::new(),
        })
        .await
    }

    pub(super) async fn decide(
        &self,
        caller: Caller,
        header: &proposal::Header,
    ) -> Result<Decision, Error> {
        let proposed =
            proposal::Message { format: proposal::Kind::Ascii, header: header.clone(), size: 0 };
        let decisions = self.mail.forward.decide(caller, vec![Proposal::Message(proposed)]).await?;
        Ok(decisions.first().copied().unwrap_or(Decision::Defer))
    }

    async fn submit(&self, delivery: Delivery) -> Result<SendResult, Error> {
        let messages = &self.mail.messages;
        match messages.submit(delivery).await {
            Ok(Accepted::Stored(id)) => {
                Ok(SendResult::Saved(mail::name_as_sent(messages, id, &self.user).await))
            }
            Ok(Accepted::Held(id)) => {
                Ok(SendResult::Held(mail::name_as_sent(messages, id, &self.user).await))
            }
            Err(Rejection::Filtered) => Ok(SendResult::Rejected),
            Err(Rejection::NoGateway) => Ok(SendResult::Unsent(Unsent::NoGateway)),
            Err(Rejection::NotACallsign(why)) => Ok(SendResult::Unsent(why.into())),
            Err(Rejection::DuplicateBid(bid)) => Err(Refusal::DuplicateBid(bid).into()),
            Err(Rejection::Store(e)) => Err(e),
        }
    }

    /// Retrieve the user's profile.
    pub(super) async fn profile(&self) -> Result<profile::Profile, userd_client::Error> {
        let profile = self.mail.profiles.get(&self.user).await?;
        Ok(profile.unwrap_or_else(|| profile::Profile::new(&self.user, self.now())))
    }

    pub(super) fn now(&self) -> jiff::Timestamp {
        self.mail.clock.now()
    }

    /// The date at this station, in UTC, as the message dates are.
    pub(super) fn today(&self) -> jiff::civil::Date {
        self.now().to_zoned_datetime(jiff::tz::TimeZone::UTC).date()
    }
}

fn not_killed(name: &message::Name, header: &message::Header) -> Result<(), ServiceError> {
    if header.killed { Err(ServiceError::Killed(name.clone())) } else { Ok(()) }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ServiceError {
    #[error("message {0} has been killed")]
    Killed(message::Name),
    #[error(transparent)]
    Unsent(#[from] Unsent),
    #[error(transparent)]
    Messagesd(#[from] Error),
    #[error(transparent)]
    Userd(#[from] userd_client::Error),
}

/// A message being composed, as SEND began it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Composition {
    pub(super) kind: message::Type,
    pub(super) dst: message::Destination,
    pub(super) subject: Option<message::Subject>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Placed {
    pub(super) at: message::At,
    pub(super) from: profile::Source,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Unsent {
    #[error("Internet mail is not configured on this BBS")]
    NoGateway,
    #[error(transparent)]
    NotACallsign(#[from] message::NotACallsign),
    #[error(transparent)]
    NotProved(#[from] NotProved),
}

/// Result of a send (create message) operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SendResult {
    /// Message was accepted and saved.
    Saved(Option<message::Name>),
    /// Message was held for review (filter matched).
    Held(Option<message::Name>),
    /// Message was rejected by a filter.
    Rejected,
    Unsent(Unsent),
}
