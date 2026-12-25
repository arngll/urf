// SPDX-License-Identifier: ISC

use messagesd_client::delivery::Accepted;
use messagesd_client::forward::Rejection;
use messagesd_client::message::{Read, Requester, Scope};
use urf::mail::{BbsConfig, Delivery, prefixed};
use urf::store::StoreError;
use urf::types::message;
use urf::types::station;
use urf::types::time::Clock;
use urf::types::user;

use crate::session::Proven;

#[derive(Clone)]
pub(crate) struct Mail {
    pub(super) messages: messagesd_client::message::Handle,
    pub(super) profiles: userd_client::profile::Handle,
    pub(super) forward: messagesd_client::forward::Handle,
    pub(super) config: BbsConfig,
    pub(super) clock: Clock,
}

pub(crate) struct Bbs {
    /// Callsign of the logged-in user.
    user: station::Callsign,
    /// The message being composed, from SEND until its body is done.
    composing: Option<Composition>,
    pub(super) mail: Mail,
}

impl Bbs {
    pub(super) fn new(user: station::Callsign, mail: Mail) -> Self {
        Self { user, composing: None, mail }
    }

    /// The callsign of the logged-in user.
    pub(super) fn user(&self) -> &station::Callsign {
        &self.user
    }

    pub(super) fn requester(&self, proven: Proven) -> Requester {
        Requester::logged_in(self.user, proven.sysop())
    }

    /// The messages that `which` selects from those the user may see, in
    /// id order.  Each call queries the store, so the result includes
    /// changes made since the last command.
    pub(super) fn select(
        &self,
        which: &message::Selection,
        requester: Requester,
    ) -> Result<Vec<message::Entry>, StoreError> {
        self.mail.messages.select(which, &Scope { requester, killed: which.killed() })
    }

    /// Read a message by its name.
    pub(super) fn read(
        &self,
        name: &message::Name,
        requester: Requester,
    ) -> Result<Read, StoreError> {
        let read = self.mail.messages.read(name, requester)?;
        if matches!(read, Read::Message(_))
            && let Err(e) = self.mail.messages.mark_shown(name, self.now(), requester)
        {
            log::warn!("marking message {name} read by {}: {e}", self.user);
        }
        Ok(read)
    }

    /// Begin composing a message of the kind and to the destination that
    /// SEND gave.  The subject and body follow line by line.
    pub(super) fn compose(
        &mut self,
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<Option<Placed>, StoreError> {
        let (dst, placed) = self.placed(kind, dst)?;
        self.composing = Some(Composition { kind, dst, subject: None });
        Ok(placed)
    }

    pub(super) fn reply_to(
        &mut self,
        name: &message::Name,
        requester: Requester,
    ) -> Result<Taken<(Composition, Option<Placed>)>, StoreError> {
        let header = match self.mail.messages.get_named(name, requester) {
            Ok(Some(header)) => header,
            Ok(None) => return Ok(Taken::NotFound),
            Err(StoreError::NotYours(_)) => return Ok(Taken::NotYours),
            Err(e) => return Err(e),
        };
        self.mark_read(name, requester);
        let subject = prefixed(&header.subject, "Re:");
        let (dst, placed) = self.placed(message::Type::Personal, (&header.from).into())?;
        let composition =
            Composition { kind: message::Type::Personal, dst, subject: Some(subject) };
        self.composing = Some(composition.clone());
        Ok(Taken::Got((composition, placed)))
    }

    pub(super) fn copy_to(
        &self,
        name: &message::Name,
        to: &station::Id,
        requester: Requester,
    ) -> Result<Taken<SendResult>, StoreError> {
        let original = match self.mail.messages.read(name, requester)? {
            Read::Message(original) => original,
            Read::NotFound => return Ok(Taken::NotFound),
            Read::NotYours => return Ok(Taken::NotYours),
        };
        self.mark_read(name, requester);
        let dst = message::Destination::Station { to: to.into(), at: None };
        self.store(message::Type::Personal, dst, &original.header.subject, &original.body)
            .map(Taken::Got)
    }

    fn mark_read(&self, name: &message::Name, requester: Requester) {
        match self.mail.messages.mark_read(name.clone(), self.now(), requester) {
            Ok(()) | Err(StoreError::NotYours(_) | StoreError::WrongState(_)) => {}
            Err(e) => log::warn!("marking message {name} read by {}: {e}", self.user),
        }
    }

    fn placed(
        &self,
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<(message::Destination, Option<Placed>), StoreError> {
        let message::Destination::Station { to, at: None } = &dst else { return Ok((dst, None)) };
        let Some(call) = station::Callsign::of(to).ok().filter(|_| kind == message::Type::Personal)
        else {
            return Ok((dst, None));
        };
        let Some(home) = self.mail.profiles.home_bbs(&call)? else { return Ok((dst, None)) };
        let placed = Placed { at: home.value, from: home.source };
        let to = to.clone();
        Ok((message::Destination::Station { to, at: Some(placed.at.clone()) }, Some(placed)))
    }

    /// Take the composition that SEND began.
    pub(super) fn take_composition(&mut self) -> Option<Composition> {
        self.composing.take()
    }

    pub(super) fn store(
        &self,
        kind: message::Type,
        dst: message::Destination,
        subject: &str,
        body: &str,
    ) -> Result<SendResult, StoreError> {
        let delivery = Delivery {
            msg_type: kind,
            from: self.user.as_str().into(),
            dst,
            bid: None,
            subject: subject.to_owned(),
            body: body.to_owned().into(),
            attachments: Vec::new(),
        };
        match self.mail.messages.submit(delivery) {
            Ok(Accepted::Stored(id)) => self.sent(id).map(SendResult::Saved),
            Ok(Accepted::Held(id)) => self.sent(id).map(SendResult::Held),
            Err(Rejection::Filtered) => Ok(SendResult::Rejected),
            Err(Rejection::NoGateway) => Ok(SendResult::NoGateway),
            Err(Rejection::DuplicateBid(bid)) => Err(StoreError::DuplicateBid(bid)),
            Err(Rejection::Store(e)) => Err(e),
        }
    }

    fn sent(&self, id: message::Id) -> Result<message::Name, StoreError> {
        if let Err(e) = self.mail.messages.mark_sent(id, &self.user) {
            log::warn!("marking message {id} seen by {}, who sent it: {e}", self.user);
        }
        let sent = message::Area::Sent(self.user.as_str().into());
        let places = self.mail.messages.places(id)?;
        places.into_iter().find(|place| place.area == sent).ok_or(StoreError::NotFound(id))
    }

    /// Retrieve the user's profile.
    pub(super) fn profile(&self) -> Result<user::Profile, StoreError> {
        let profile = self.mail.profiles.get(&self.user)?;
        Ok(profile.unwrap_or_else(|| user::Profile::new(&self.user, self.now())))
    }

    pub(super) fn now(&self) -> jiff::Timestamp {
        self.mail.clock.now()
    }

    /// The date at this station, in UTC, as the message dates are.
    pub(super) fn today(&self) -> jiff::civil::Date {
        self.now().to_zoned_datetime(jiff::tz::TimeZone::UTC).date()
    }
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
    pub(super) from: user::Source,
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
