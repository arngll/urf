// SPDX-License-Identifier: ISC

use bytes::Bytes;
use messagesd_client::delivery::Accepted;
use messagesd_client::forward::Rejection;
use messagesd_client::message::{Read, Requester, Scope};
use messagesd_client::{Error, Refusal};
use urf::station;
use urf::time::Clock;
use urf_mail::message;
use urf_mail::{Delivery, prefixed};
use userd_client::profile;

use super::BbsConfig;
use crate::session::Proven;

#[derive(Clone)]
pub(crate) struct Mail {
    pub(super) messages: messagesd_client::message::Handle,
    pub(super) traffic: messagesd_client::traffic::Handle,
    pub(super) profiles: userd_client::profile::Handle,
    pub(super) forward: messagesd_client::forward::Handle,
    pub(super) config: BbsConfig,
    pub(super) clock: Clock,
}

#[derive(Clone)]
pub(crate) struct Bbs {
    /// Callsign of the logged-in user.
    user: station::Callsign,
    pub(super) mail: Mail,
}

impl Bbs {
    pub(super) fn new(user: station::Callsign, mail: Mail) -> Self {
        Self { user, mail }
    }

    /// The callsign of the logged-in user.
    pub(super) fn user(&self) -> &station::Callsign {
        &self.user
    }

    pub(super) fn requester(&self, proven: Proven) -> Requester {
        Requester::logged_in(self.user, proven.roles())
    }

    /// The messages that `which` selects from those the user may see, in
    /// id order.  Each call queries the store, so the result includes
    /// changes made since the last command.
    pub(super) async fn select(
        &self,
        which: &message::Selection,
        requester: Requester,
    ) -> Result<Vec<message::Entry>, Error> {
        self.mail.messages.select(which, &Scope { requester, killed: which.killed() }).await
    }

    pub(super) async fn name_of(&self, id: message::Id) -> Result<Option<message::Name>, Error> {
        let places = self.mail.messages.places(id).await?;
        let open = places.iter().find(|place| place.area.open_to(Some(&self.user)));
        Ok(open.or(places.first()).cloned())
    }

    /// Read a message by its name.
    pub(super) async fn read(
        &self,
        name: &message::Name,
        requester: Requester,
    ) -> Result<Read, Error> {
        self.mail.messages.read(name, requester).await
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
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<(Composition, Option<Placed>), userd_client::Error> {
        let (dst, placed) = self.placed(kind, dst).await?;
        Ok((Composition { kind, dst, subject: None }, placed))
    }

    pub(super) async fn reply_to(
        &self,
        name: &message::Name,
        requester: Requester,
    ) -> Result<Taken<(Composition, Option<Placed>)>, ServiceError> {
        let header = match self.mail.messages.get_named(name, requester).await {
            Ok(Some(header)) => header,
            Ok(None) => return Ok(Taken::NotFound),
            Err(Error::Refused(Refusal::NotYours(_))) => return Ok(Taken::NotYours),
            Err(e) => return Err(e.into()),
        };
        self.mark_read(name, requester).await;
        let subject = prefixed(&header.subject, "Re:");
        let (dst, placed) = self.placed(message::Type::Personal, (&header.from).into()).await?;
        let composition =
            Composition { kind: message::Type::Personal, dst, subject: Some(subject) };
        Ok(Taken::Got((composition, placed)))
    }

    pub(super) async fn copy_to(
        &self,
        name: &message::Name,
        to: &station::Id,
        requester: Requester,
    ) -> Result<Taken<SendResult>, Error> {
        let original = match self.mail.messages.read(name, requester).await? {
            Read::Message(original) => original,
            Read::NotFound => return Ok(Taken::NotFound),
            Read::NotYours => return Ok(Taken::NotYours),
        };
        self.mark_read(name, requester).await;
        let dst = message::Destination::Station { to: to.into(), at: None };
        self.store(message::Type::Personal, dst, &original.header.subject, original.body)
            .await
            .map(Taken::Got)
    }

    async fn mark_read(&self, name: &message::Name, requester: Requester) {
        match self.mail.messages.mark_read(name.clone(), self.now(), requester).await {
            Ok(()) | Err(Error::Refused(Refusal::NotYours(_) | Refusal::WrongState(_))) => {}
            Err(e) => log::warn!("marking message {name} read by {}: {e}", self.user),
        }
    }

    async fn placed(
        &self,
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<(message::Destination, Option<Placed>), userd_client::Error> {
        let message::Destination::Station { to, at: None } = &dst else { return Ok((dst, None)) };
        let Some(call) = station::Callsign::of(to).ok().filter(|_| kind == message::Type::Personal)
        else {
            return Ok((dst, None));
        };
        let Some(home) = self.mail.profiles.home_bbs(&call).await? else { return Ok((dst, None)) };
        let placed = Placed { at: home.value, from: home.source };
        let to = to.clone();
        Ok((message::Destination::Station { to, at: Some(placed.at.clone()) }, Some(placed)))
    }

    pub(super) async fn store(
        &self,
        kind: message::Type,
        dst: message::Destination,
        subject: &str,
        body: impl Into<Bytes>,
    ) -> Result<SendResult, Error> {
        let delivery = Delivery {
            msg_type: kind,
            from: self.user.as_str().into(),
            dst,
            bid: None,
            subject: subject.to_owned(),
            body: body.into(),
            attachments: Vec::new(),
        };
        match self.mail.messages.submit(delivery).await {
            Ok(Accepted::Stored(id)) => self.sent(id).await.map(SendResult::Saved),
            Ok(Accepted::Held(id)) => self.sent(id).await.map(SendResult::Held),
            Err(Rejection::Filtered) => Ok(SendResult::Rejected),
            Err(Rejection::NoGateway) => Ok(SendResult::NoGateway),
            Err(Rejection::DuplicateBid(bid)) => Err(Refusal::DuplicateBid(bid).into()),
            Err(Rejection::Store(e)) => Err(e),
        }
    }

    async fn sent(&self, id: message::Id) -> Result<message::Name, Error> {
        if let Err(e) = self.mail.messages.mark_sent(id, &self.user).await {
            log::warn!("marking message {id} seen by {}, who sent it: {e}", self.user);
        }
        let sent = message::Area::sent_by(&self.user);
        let places = self.mail.messages.places(id).await?;
        let sent = places.into_iter().find(|place| place.area == sent);
        Ok(sent.ok_or(Refusal::NotFound(id))?)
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

#[derive(Debug, thiserror::Error)]
pub(super) enum ServiceError {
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
    pub(super) subject: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Placed {
    pub(super) at: message::At,
    pub(super) from: profile::Source,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Taken<T> {
    Got(T),
    NotFound,
    NotYours,
}

/// Result of a send (create message) operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SendResult {
    /// Message was accepted and saved.
    Saved(message::Name),
    /// Message was held for review (filter matched).
    Held(message::Name),
    /// Message was rejected by a filter.
    Rejected,
    NoGateway,
}
