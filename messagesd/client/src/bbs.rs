// SPDX-License-Identifier: ISC

//! BBS controller — the "C" in MVC.
//!
//! [`Bbs`] orchestrates BBS operations on the model (message and profile
//! stores).  Methods take parsed, validated arguments and return structured
//! data.  The controller is unaware of the UI medium; formatting and
//! command parsing are the responsibility of the UIs, ubbnode's `TextUi`
//! and stationd's webmail.

use jiff::Timestamp;
use urf::mail::BbsConfig;
use urf::store::StoreError;
use urf::types::message;
use urf::types::station;
use urf::types::time::Clock;
use urf::types::user;
use urf::types::wp;
use userd_client::profile;

use crate::message::{Category, Scope, Sequence, SequenceMark};

#[derive(Clone)]
pub struct Mail {
    pub messages: crate::message::Handle,
    pub profiles: profile::Handle,
    pub forward: crate::forward::Handle,
    pub config: BbsConfig,
    pub clock: Clock,
}

/// BBS controller — per-session state plus store handles.
///
/// Each interactive or web session that needs BBS functionality creates
/// its own `Bbs` instance.  The session is "in BBS mode" because it holds
/// this struct (typestate pattern).
///
/// Methods return structured data, not formatted strings.  The UIs
/// are responsible for rendering results into the appropriate medium
/// (text, HTML, etc.).
pub struct Bbs {
    /// Callsign of the logged-in user.
    operator: station::Callsign,
    /// Whether the user has sysop privileges.
    is_sysop: bool,
    /// Message store handle (cloned, channel-based).
    messages: crate::message::Handle,
    /// Profile store handle (cloned, channel-based).
    profiles: profile::Handle,
    /// White Pages store handle (for profile cross-updates).
    wp: userd_client::wp::Handle,
    clock: Clock,
    /// The forward task, which routes a stored message to the forward
    /// partners it is addressed for.
    forward: crate::forward::Handle,
    /// The message being composed, from SEND until its body is done.
    composing: Option<Composition>,
    /// BBS configuration.
    config: BbsConfig,
}

impl Bbs {
    /// Create a new BBS controller for the given callsign.
    ///
    /// The UI can then query [`count_new`](Self::count_new) and
    /// [`is_sysop`](Self::is_sysop) to render a welcome message appropriate
    /// for its medium.
    pub fn new(operator: station::Callsign, is_sysop: bool, mail: Mail) -> Self {
        let Mail { messages, profiles, forward, config, clock } = mail;
        let wp = profiles.white_pages();
        Self { operator, is_sysop, composing: None, messages, profiles, wp, forward, config, clock }
    }

    /// Begin composing a message of the kind and to the destination that
    /// SEND gave.  The subject and body follow line by line.
    pub fn compose(
        &mut self,
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<Option<Placed>, StoreError> {
        let (dst, placed) = self.placed(kind, dst)?;
        self.composing = Some(Composition { kind, dst, subject: None });
        Ok(placed)
    }

    pub fn reply_to(
        &mut self,
        id: message::Id,
    ) -> Result<Taken<(Composition, Option<Placed>)>, StoreError> {
        let header = match self.fetch(id)? {
            Taken::Got((header, _)) => header,
            Taken::NotFound => return Ok(Taken::NotFound),
            Taken::NotYours => return Ok(Taken::NotYours),
        };
        let subject = prefixed(&header.subject, "Re:");
        let (dst, placed) = self.placed(message::Type::Personal, (&header.from).into())?;
        let composition =
            Composition { kind: message::Type::Personal, dst, subject: Some(subject) };
        self.composing = Some(composition.clone());
        Ok(Taken::Got((composition, placed)))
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
        let placed = match self.profiles.lookup_homebbs(&call)? {
            Some(at) => Some(Placed { at, from: HomeFrom::User }),
            None => {
                self.wp.lookup_homebbs(&call)?.map(|at| Placed { at, from: HomeFrom::WhitePages })
            }
        };
        let Some(placed) = placed else { return Ok((dst, None)) };
        let to = to.clone();
        Ok((message::Destination::Station { to, at: Some(placed.at.clone()) }, Some(placed)))
    }

    pub fn copy_to(
        &self,
        id: message::Id,
        to: &station::Id,
    ) -> Result<Taken<SendResult>, StoreError> {
        let (header, body) = match self.fetch(id)? {
            Taken::Got(original) => original,
            Taken::NotFound => return Ok(Taken::NotFound),
            Taken::NotYours => return Ok(Taken::NotYours),
        };
        let sent = self.store(Outgoing::text(
            message::Type::Personal,
            message::Destination::Station { to: to.into(), at: None },
            &header.subject,
            &body,
        ))?;
        Ok(Taken::Got(sent))
    }

    /// Take the composition that SEND began.
    pub fn take_composition(&mut self) -> Option<Composition> {
        self.composing.take()
    }

    /// The callsign of the logged-in user.
    pub fn operator(&self) -> &station::Callsign {
        &self.operator
    }

    pub fn reaches(&self, dst: &message::Destination) -> bool {
        !matches!(dst, message::Destination::Email(_)) || self.config.isp_gateway
    }

    /// The address at which `O` reaches a person, if the station runs a
    /// talk service.
    pub fn talks_at(&self) -> Option<&station::Id> {
        self.config.operator.as_ref()
    }

    pub fn call(&self) -> &str {
        self.operator.as_str()
    }

    /// Whether the user has sysop privileges.
    pub fn is_sysop(&self) -> bool {
        self.is_sysop
    }

    pub fn admit_sysop(&mut self) {
        self.is_sysop = true;
    }

    /// The messages that `which` selects from those the user may see, in
    /// id order.  Each call queries the store, so the result includes
    /// changes made since the last command.
    pub fn select(&self, which: &message::Selection) -> Result<Vec<message::Entry>, StoreError> {
        self.messages.select(which, &self.scope(which))
    }

    pub fn under(&self, numbered: &message::Numbered) -> Result<Vec<message::Entry>, StoreError> {
        if !self.may_go_to(&numbered.area) {
            return Ok(Vec::new());
        }
        let which = message::Selection::Numbered(vec![numbered.clone()]);
        let mut scope = Scope { sysop: true, killed: false, ..self.scope(&which) };
        let mut found = self.messages.select(&which, &scope)?;
        scope.killed = true;
        found.extend(self.messages.select(&which, &scope)?);
        found.sort_by_key(|entry| entry.name.number);
        Ok(found)
    }

    fn may_go_to(&self, area: &message::Area) -> bool {
        self.is_sysop || area.open_to(&self.operator)
    }

    pub fn mark(
        &self,
        name: &message::sequence::Name,
        which: &message::Selection,
        mark: SequenceMark,
    ) -> Result<usize, StoreError> {
        self.messages.mark_sequence(name, which, mark, &self.scope(which))
    }

    pub fn sequences(&self) -> Result<Vec<Sequence>, StoreError> {
        self.messages.sequences(&self.operator)
    }

    fn scope(&self, which: &message::Selection) -> Scope {
        Scope {
            operator: self.operator,
            sysop: self.is_sysop,
            now: self.clock.now(),
            killed: which.killed(),
        }
    }

    /// Read a message by its name.
    pub fn read(&self, name: &message::Name) -> Result<Read, StoreError> {
        if !self.may_go_to(&name.area) {
            return Ok(Read::NotFound);
        }
        let Some(header) = self.messages.get_named(name)? else { return Ok(Read::NotFound) };
        let Some((header, body)) = self.opened(header)? else { return Ok(Read::NotYours) };
        self.mark_seen(name);
        Ok(Read::Message(Box::new(MessageContent { name: name.clone(), header, body })))
    }

    fn mark_seen(&self, name: &message::Name) {
        let seen = message::sequence::Name::seen();
        let which = message::Selection::Numbered(vec![name.clone().into()]);
        if let Err(e) = self.mark(&seen, &which, SequenceMark::Add) {
            log::warn!("marking message {name} seen by {}: {e}", self.operator);
        }
    }

    fn fetch(&self, id: message::Id) -> Result<Taken<(message::Header, String)>, StoreError> {
        let Some(header) = self.messages.get_header(id)? else { return Ok(Taken::NotFound) };
        Ok(self.opened(header)?.map_or(Taken::NotYours, Taken::Got))
    }

    fn opened(
        &self,
        header: message::Header,
    ) -> Result<Option<(message::Header, String)>, StoreError> {
        if !header.readable_by(&self.operator, self.is_sysop) {
            return Ok(None);
        }
        let body = self.messages.read_body(header.id)?;

        // Mark personal messages as read.
        if header.msg_type == message::Type::Personal && header.dst.names(self.operator.as_str()) {
            let _ = self.messages.mark_read(header.id, self.clock.now());
        }

        Ok(Some((header, body)))
    }

    pub fn attachment(&self, id: message::Id, index: usize) -> Result<Attached, StoreError> {
        let Some(header) = self.messages.get_header(id)? else {
            return Ok(Attached::NotFound);
        };
        if !header.readable_by(&self.operator, self.is_sysop) {
            return Ok(Attached::NotYours);
        }
        let Some(descriptor) = header.attachments.get(index).cloned() else {
            return Ok(Attached::NotFound);
        };
        let bytes = self.messages.read_attachment(id, index)?;
        Ok(Attached::Data { descriptor, bytes })
    }

    pub fn hold(&self, id: message::Id) -> Result<Holding, StoreError> {
        Ok(match self.messages.get_header(id)? {
            None => Holding::NotFound(id),
            Some(header) if header.held => Holding::AlreadyHeld(id),
            Some(_) => {
                self.messages.hold_message(id)?;
                Holding::Held(id)
            }
        })
    }

    pub fn unhold(&self, id: message::Id) -> Result<Holding, StoreError> {
        Ok(match self.messages.get_header(id)? {
            None => Holding::NotFound(id),
            Some(header) if !header.held => Holding::NotHeld(id),
            Some(_) => {
                self.messages.unhold_message(id)?;
                Holding::Released(id)
            }
        })
    }

    /// Kill (delete) a message by ID: the sysop may kill any, an
    /// operator their own.
    pub fn kill(&self, id: message::Id) -> Result<KillResult, StoreError> {
        let header = self.messages.get_header(id)?.ok_or(StoreError::NotFound(id))?;
        let own =
            header.from.is(self.operator.as_str()) || header.dst.names(self.operator.as_str());
        if !(self.is_sysop || own) {
            return Ok(KillResult::NotYours);
        }
        self.messages.kill_message(id)?;
        Ok(KillResult::Killed(id))
    }

    pub fn unkill(&self, id: message::Id) -> Result<UnkillResult, StoreError> {
        let header = self.messages.get_header(id)?.ok_or(StoreError::NotFound(id))?;
        let own =
            header.from.is(self.operator.as_str()) || header.dst.names(self.operator.as_str());
        if !(self.is_sysop || own) {
            return Ok(UnkillResult::NotYours);
        }
        self.messages.unkill_message(id)?;
        Ok(UnkillResult::Unkilled(id))
    }

    pub fn deliver(&self, id: message::Id) -> Result<DeliverResult, StoreError> {
        let header = self.messages.get_header(id)?.ok_or(StoreError::NotFound(id))?;
        if header.msg_type != message::Type::Traffic {
            return Ok(DeliverResult::NotTraffic);
        }
        if !(self.is_sysop || header.dst.names(self.operator.as_str())) {
            return Ok(DeliverResult::NotYours);
        }
        self.messages.mark_delivered(id)?;
        Ok(DeliverResult::Delivered(id))
    }

    /// Count new (unread) personal messages for the current user.
    pub fn count_new(&self) -> Result<usize, StoreError> {
        self.messages.count_new_for(&self.operator)
    }

    /// Total message count.
    pub fn message_count(&self) -> Result<usize, StoreError> {
        self.messages.message_count()
    }

    pub fn known(&self, operator: &station::Callsign) -> Result<Option<user::Known>, StoreError> {
        if let Some(profile) = self.profiles.get(operator)?
            && !profile.is_blank()
        {
            return Ok(Some(user::Known::from(profile)));
        }
        Ok(self.wp.lookup(operator)?.map(user::Known::from))
    }

    pub fn known_by(&self, query: &user::Query) -> Result<Vec<user::Known>, StoreError> {
        self.profiles.known_by(query)
    }

    pub fn categories(&self) -> Result<Vec<Category>, StoreError> {
        self.messages.categories(Some(&self.operator))
    }

    /// Filter a new message and store it.
    ///
    /// Returns structured information about the outcome.  Storing the
    /// message does not route it to forward partners.  The caller asks
    /// the forward task to do that, through [`forward`](Self::forward);
    /// if it never does, the task finds the message on its own timer.
    pub fn store(&self, outgoing: Outgoing) -> Result<SendResult, StoreError> {
        use crate::delivery::Accepted;
        use crate::forward::Rejection;
        let Outgoing { kind: msg_type, dst, bid, subject, body, attachments } = outgoing;
        let delivery = urf::mail::Delivery {
            msg_type,
            from: self.operator.as_str().into(),
            dst,
            bid,
            subject,
            body: bytes::Bytes::from(body),
            attachments,
        };
        match self.messages.submit(delivery) {
            Ok(Accepted::Stored(id)) => Ok(SendResult::Saved(Box::new(self.sent(id)?))),
            Ok(Accepted::Held(id)) => Ok(SendResult::Held(Box::new(self.sent(id)?))),
            Err(Rejection::Filtered) => Ok(SendResult::Rejected),
            Err(Rejection::DuplicateBid(bid)) => Err(StoreError::DuplicateBid(bid)),
            Err(Rejection::Store(e)) => Err(e),
        }
    }

    fn sent(&self, id: message::Id) -> Result<message::Entry, StoreError> {
        let header = self.messages.get_header(id)?.ok_or(StoreError::NotFound(id))?;
        let places = self.messages.places(id)?;
        let own = message::Area::of_user(&self.operator);
        for place in places.iter().filter(|place| place.area != own) {
            self.mark_seen(place);
        }
        let sent = message::Area::Sent(self.operator.as_str().into());
        let name = places.into_iter().find(|place| place.area == sent);
        Ok(message::Entry { name: name.ok_or(StoreError::NotFound(id))?, header })
    }

    /// A handle to the forward task, to tell it that a message was stored.
    pub fn forward(&self) -> crate::forward::Handle {
        self.forward.clone()
    }

    // ── Profile operations ─────────────────────────────────────

    /// Retrieve the user's profile.
    pub fn view_profile(&self) -> Result<user::Profile, StoreError> {
        let now = self.clock.now();
        self.profiles.get_or_create(&self.operator, now)
    }

    /// Update the user's display name.
    pub fn set_name(&self, name: &str) -> Result<(), StoreError> {
        let now = self.clock.now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.name = name.to_string();
        self.profiles.put(&profile)?;
        self.wp_update(&wp::UpdateInfo { name: Some(name.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// Update the user's home BBS.
    pub fn set_homebbs(&self, homebbs: &message::At) -> Result<(), StoreError> {
        let now = self.clock.now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.homebbs = Some(homebbs.clone());
        self.profiles.put(&profile)?;
        self.wp_update(
            &wp::UpdateInfo { homebbs: Some(homebbs.clone()), ..Default::default() },
            now,
        );
        Ok(())
    }

    /// Update the user's QTH (location).
    pub fn set_qth(&self, qth: &str) -> Result<(), StoreError> {
        let now = self.clock.now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.qth = qth.to_string();
        self.profiles.put(&profile)?;
        self.wp_update(&wp::UpdateInfo { qth: Some(qth.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// Update the user's ZIP/postal code.
    pub fn set_zip(&self, zip: &str) -> Result<(), StoreError> {
        let now = self.clock.now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.zip = zip.to_string();
        self.profiles.put(&profile)?;
        self.wp_update(&wp::UpdateInfo { zip: Some(zip.to_string()), ..Default::default() }, now);
        Ok(())
    }

    pub fn now(&self) -> jiff::Timestamp {
        self.clock.now()
    }

    /// The date at this station, in UTC, as the message dates are.
    pub fn today(&self) -> jiff::civil::Date {
        self.now().to_zoned_datetime(jiff::tz::TimeZone::UTC).date()
    }

    // ── Helpers ────────────────────────────────────────────────

    /// Best-effort WP update; errors are swallowed.
    fn wp_update(&self, info: &wp::UpdateInfo, now: Timestamp) {
        if let Err(e) = self.wp.update(&self.operator, wp::Type::User, info, now) {
            log::warn!("WP update for {}: {e}", self.operator);
        }
    }
}

/// A message being composed, as SEND began it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Composition {
    pub kind: message::Type,
    pub dst: message::Destination,
    pub subject: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub at: message::At,
    pub from: HomeFrom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeFrom {
    User,
    WhitePages,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken<T> {
    Got(T),
    NotFound,
    NotYours,
}

/// Content of a read message.
#[derive(Debug, Clone, PartialEq)]
pub struct MessageContent {
    pub name: message::Name,
    pub header: message::Header,
    /// The message body text.
    pub body: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    Message(Box<MessageContent>),
    NotFound,
    NotYours,
}

#[derive(Debug, Clone)]
pub enum Attached {
    Data { descriptor: message::Attachment, bytes: Vec<u8> },
    NotFound,
    NotYours,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub kind: message::Type,
    pub dst: message::Destination,
    pub bid: Option<message::Bid>,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<urf::mail::Attachment>,
}

impl Outgoing {
    pub fn text(kind: message::Type, dst: message::Destination, subject: &str, body: &str) -> Self {
        Self {
            kind,
            dst,
            bid: None,
            subject: subject.to_owned(),
            body: body.to_owned(),
            attachments: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holding {
    Held(message::Id),
    AlreadyHeld(message::Id),
    Released(message::Id),
    NotHeld(message::Id),
    NotFound(message::Id),
}

/// Result of a kill operation.
#[derive(Debug, Clone)]
pub enum KillResult {
    /// Message was successfully killed.
    Killed(message::Id),
    NotYours,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnkillResult {
    Unkilled(message::Id),
    NotYours,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliverResult {
    Delivered(message::Id),
    NotYours,
    NotTraffic,
}

/// Result of a send (create message) operation.
#[derive(Debug, Clone)]
pub enum SendResult {
    /// Message was accepted and saved.
    Saved(Box<message::Entry>),
    /// Message was held for review (filter matched).
    Held(Box<message::Entry>),
    /// Message was rejected by a filter.
    Rejected,
}

/// `subject` under `tag` (`Re:` or `FW:`), unless it already is.
pub fn prefixed(subject: &str, tag: &str) -> String {
    if subject.get(..tag.len()).is_some_and(|head| head.eq_ignore_ascii_case(tag)) {
        subject.to_owned()
    } else {
        format!("{tag} {subject}")
    }
}
