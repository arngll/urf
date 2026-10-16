// SPDX-License-Identifier: ISC

//! BBS controller — the "C" in MVC.
//!
//! [`Bbs`] orchestrates BBS operations on the model (message and profile
//! stores).  Methods take parsed, validated arguments and return structured
//! data.  The controller is unaware of the UI medium; formatting and
//! command parsing are the responsibility of the UIs, [`super::TextUi`]
//! and the webmail.

use jiff::Timestamp;
use urf::config::FilterResult;
use urf::mail::BbsConfig;
use urf::mail::filters;
use urf::mail::filters::Filter as _;
use urf::store::StoreError;
use urf::store::message as message_store;
use urf::store::profile;
use urf::types::message;
use urf::types::station;
use urf::types::time::Clock;
use urf::types::user;
use urf::types::wp;

/// Why a send did not happen.
///
/// A message goes to the store through the forward task, so either the
/// store refused it or the task is gone.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SendError {
    /// The store could not hold it.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The forward task is unreachable, so nothing was stored.
    #[error(transparent)]
    Forward(#[from] urf::mail::forward::Error),
}

#[derive(Clone)]
pub(crate) struct Mail {
    pub messages: message_store::Handle,
    pub profiles: profile::Handle,
    pub wp: urf::store::wp::Handle,
    pub forward: urf::mail::forward::Handle,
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
pub(crate) struct Bbs {
    /// Callsign of the logged-in user.
    operator: station::Callsign,
    /// Whether the user has sysop privileges.
    is_sysop: bool,
    /// Last message ID returned by a list operation.
    last_listed: message::Id,
    /// Last message ID read (for next/previous navigation).
    last_read: message::Id,
    /// Message store handle (cloned, channel-based).
    messages: message_store::Handle,
    /// Profile store handle (cloned, channel-based).
    profiles: profile::Handle,
    /// White Pages store handle (for profile cross-updates).
    wp: urf::store::wp::Handle,
    clock: Clock,
    /// The forward task, which is how a message gets created.
    ///
    /// Not the store: a message this station composes has to be
    /// offered to the forward partners it is addressed for, and the
    /// task that owns the forward engine is what does both (usrv-3gx).
    forward: urf::mail::forward::Handle,
    /// The message being composed, from SEND until its body is done.
    composing: Option<Composition>,
    /// BBS configuration (sysop calls, filters, etc.).
    config: BbsConfig,
}

impl Bbs {
    /// Create a new BBS controller for the given callsign.
    ///
    /// Reads the caller's profile for where NEW begins.  The UI can then
    /// query [`count_new`](Self::count_new) and [`is_sysop`](Self::is_sysop)
    /// to render a welcome message appropriate for its medium.
    pub(crate) fn new(
        operator: station::Callsign,
        is_sysop: bool,
        mail: Mail,
    ) -> Result<Self, StoreError> {
        let Mail { messages, profiles, wp, forward, config, clock } = mail;
        let last_listed = profiles.get_or_create(&operator, clock.now())?.last_listed;
        Ok(Self {
            operator,
            is_sysop,
            last_listed,
            last_read: message::Id(0),
            composing: None,
            messages,
            profiles,
            wp,
            forward,
            config,
            clock,
        })
    }

    /// Begin composing a message: SEND has said whom to and of what
    /// kind, and the subject and body follow line by line.
    pub(crate) fn compose(
        &mut self,
        kind: message::Type,
        dst: message::Destination,
    ) -> Result<Option<Placed>, StoreError> {
        let (dst, placed) = self.placed(kind, dst)?;
        self.composing = Some(Composition { kind, dst, subject: None });
        Ok(placed)
    }

    pub(crate) fn reply_to(
        &mut self,
        id: message::Id,
    ) -> Result<Taken<(Composition, Option<Placed>)>, StoreError> {
        let content = match self.read(id)? {
            Read::Message(content) => content,
            Read::NotFound => return Ok(Taken::NotFound),
            Read::NotYours => return Ok(Taken::NotYours),
        };
        let subject = super::format::prefixed(&content.header.subject, "Re:");
        let (dst, placed) = self.placed(message::Type::Personal, (&content.header.from).into())?;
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

    pub(crate) fn copy_to(
        &mut self,
        id: message::Id,
        to: &station::Id,
    ) -> Result<Taken<SendResult>, SendError> {
        let content = match self.read(id)? {
            Read::Message(content) => content,
            Read::NotFound => return Ok(Taken::NotFound),
            Read::NotYours => return Ok(Taken::NotYours),
        };
        let sent = self.store(Outgoing::text(
            message::Type::Personal,
            message::Destination::Station { to: to.into(), at: None },
            &content.header.subject,
            &content.body,
        ))?;
        Ok(Taken::Got(sent))
    }

    /// The composition SEND began, taken by whoever collects it.
    pub(crate) fn take_composition(&mut self) -> Option<Composition> {
        self.composing.take()
    }

    /// The callsign of the logged-in user.
    pub(crate) fn operator(&self) -> &station::Callsign {
        &self.operator
    }

    pub(crate) fn reaches(&self, dst: &message::Destination) -> bool {
        !matches!(dst, message::Destination::Email(_)) || self.config.isp_gateway
    }

    /// Where `O` reaches a person, when the station runs a talk
    /// service to reach one at.
    pub(crate) fn talks_at(&self) -> Option<&station::Id> {
        self.config.operator.as_ref()
    }

    pub(crate) fn password_hash(&self) -> &urf::identity::Params {
        &self.config.password_hash
    }

    pub(crate) fn call(&self) -> &str {
        self.operator.as_str()
    }

    /// Whether the user has sysop privileges.
    pub(crate) fn is_sysop(&self) -> bool {
        self.is_sysop
    }

    /// List all message headers (non-killed), optionally limited.
    ///
    /// Updates `last_listed` to the highest ID returned.
    fn shown(&self, header: &message::Header, killed: bool) -> bool {
        header.killed == killed && header.readable_by(&self.operator, self.is_sysop)
    }

    /// The messages `which` selects, of those the user may see, in
    /// id order.  The store is asked now, so a query stays true as
    /// the store changes between commands.
    pub(crate) fn select(
        &self,
        which: &message::Selection,
    ) -> Result<Vec<message::Header>, StoreError> {
        let all: Vec<message::Header> = self
            .messages
            .all_headers()?
            .into_iter()
            .filter(|h| self.shown(h, which.killed()))
            .collect();
        Ok(self.pick(which, &all))
    }

    fn pick(&self, which: &message::Selection, all: &[message::Header]) -> Vec<message::Header> {
        use message::Selection;
        let keep = |f: &dyn Fn(&message::Header) -> bool| -> Vec<message::Header> {
            all.iter().filter(|h| f(h)).cloned().collect()
        };
        let now = self.clock.now();
        match which {
            Selection::All => all.to_vec(),
            Selection::New => keep(&|h| h.id > self.last_listed),
            Selection::Mine => keep(&|h| h.dst.names(self.operator.as_str())),
            Selection::Ids(ids) => keep(&|h| ids.contains(&h.id)),
            Selection::From(call) => keep(&|h| h.from.is(call)),
            Selection::To(call) => keep(&|h| h.dst.names(call)),
            Selection::At(bbs) => keep(
                &|h| matches!(&h.dst, message::Destination::Station { at: Some(at), .. } if at.is_named(bbs)),
            ),
            Selection::Kind(kind) => keep(&|h| h.msg_type == *kind),
            Selection::Status(status) => keep(&|h| h.status() == *status),
            Selection::Bulletins(category) => keep(&|h| {
                h.msg_type == message::Type::Bulletin
                    && category.as_ref().is_none_or(|category| h.dst.names(category))
            }),
            Selection::OlderThan(days) => {
                let before = now - jiff::SignedDuration::from_hours(24 * i64::from(*days));
                keep(&|h| h.created < before)
            }
            Selection::Since(date) => {
                let from = date.to_zoned(jiff::tz::TimeZone::UTC).map(|z| z.timestamp());
                keep(&|h| from.as_ref().is_ok_and(|from| h.created >= *from))
            }
            Selection::Last(n, of) => {
                let mut picked = self.pick(of, all);
                if picked.len() > *n {
                    picked.drain(..picked.len() - *n);
                }
                picked
            }
            Selection::And(a, b) => {
                let b: Vec<message::Id> = self.pick(b, all).into_iter().map(|h| h.id).collect();
                self.pick(a, all).into_iter().filter(|h| b.contains(&h.id)).collect()
            }
            Selection::Or(a, b) => {
                let mut ids: Vec<message::Id> =
                    self.pick(a, all).into_iter().map(|h| h.id).collect();
                ids.extend(self.pick(b, all).into_iter().map(|h| h.id));
                keep(&|h| ids.contains(&h.id))
            }
            Selection::Not(a) => {
                let a: Vec<message::Id> = self.pick(a, all).into_iter().map(|h| h.id).collect();
                keep(&|h| !a.contains(&h.id))
            }
            Selection::Reversed(of) => {
                let mut picked = self.pick(of, all);
                picked.reverse();
                picked
            }
            Selection::Listed(headers) => {
                let ids: Vec<message::Id> = headers.iter().map(|h| h.id).collect();
                keep(&|h| ids.contains(&h.id))
            }
        }
    }

    /// A listing was shown: NEW is what comes after its last message,
    /// in this session and the next.
    pub(crate) fn listed(&mut self, headers: &[message::Header]) -> Result<(), StoreError> {
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
            let mut profile = self.profiles.get_or_create(&self.operator, self.clock.now())?;
            profile.last_listed = last.id;
            self.profiles.put(profile)?;
        }
        Ok(())
    }

    /// The messages `which` selects, listed: NEW is what follows.
    pub(crate) fn list(
        &mut self,
        which: &message::Selection,
    ) -> Result<Vec<message::Header>, StoreError> {
        let headers = self.select(which)?;
        self.listed(&headers)?;
        Ok(headers)
    }

    /// Read a message by ID.
    pub(crate) fn read(&mut self, id: message::Id) -> Result<Read, StoreError> {
        let header = self.messages.get_header(id)?;
        let Some(header) = header else { return Ok(Read::NotFound) };
        if !header.readable_by(&self.operator, self.is_sysop) {
            return Ok(Read::NotYours);
        }
        let body = self.messages.read_body(id)?;
        self.last_read = id;

        // Mark personal messages as read.
        if header.msg_type == message::Type::Personal && header.dst.names(self.operator.as_str()) {
            let _ = self.messages.mark_read(id, self.clock.now());
        }

        Ok(Read::Message(Box::new(MessageContent { header, body })))
    }

    pub(crate) fn attachment(&self, id: message::Id, index: usize) -> Result<Attached, StoreError> {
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

    pub(crate) fn hold(&self, id: message::Id) -> Result<Holding, StoreError> {
        Ok(match self.messages.get_header(id)? {
            None => Holding::NotFound(id),
            Some(header) if header.held => Holding::AlreadyHeld(id),
            Some(_) => {
                self.messages.hold_message(id)?;
                Holding::Held(id)
            }
        })
    }

    pub(crate) fn unhold(&self, id: message::Id) -> Result<Holding, StoreError> {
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
    pub(crate) fn kill(&self, id: message::Id) -> Result<KillResult, StoreError> {
        let header = self.messages.get_header(id)?.ok_or(StoreError::NotFound(id))?;
        let own =
            header.from.is(self.operator.as_str()) || header.dst.names(self.operator.as_str());
        if !(self.is_sysop || own) {
            return Ok(KillResult::NotYours);
        }
        self.messages.kill_message(id)?;
        Ok(KillResult::Killed(id))
    }

    pub(crate) fn unkill(&self, id: message::Id) -> Result<UnkillResult, StoreError> {
        let header = self.messages.get_header(id)?.ok_or(StoreError::NotFound(id))?;
        let own =
            header.from.is(self.operator.as_str()) || header.dst.names(self.operator.as_str());
        if !(self.is_sysop || own) {
            return Ok(UnkillResult::NotYours);
        }
        self.messages.unkill_message(id)?;
        Ok(UnkillResult::Unkilled(id))
    }

    pub(crate) fn deliver(&self, id: message::Id) -> Result<DeliverResult, StoreError> {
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
    pub(crate) fn count_new(&self) -> Result<usize, StoreError> {
        self.messages.count_new_for(&self.operator)
    }

    /// Total message count.
    pub(crate) fn message_count(&self) -> Result<usize, StoreError> {
        self.messages.message_count()
    }

    pub(crate) fn known(&self, operator: &station::Callsign) -> Result<Option<Known>, StoreError> {
        if let Some(profile) = self.profiles.get(operator)?
            && !profile.is_blank()
        {
            return Ok(Some(Known::from(profile)));
        }
        Ok(self.wp.lookup(operator)?.map(Known::from))
    }

    pub(crate) fn known_by(&self, query: &urf::store::Query) -> Result<Vec<Known>, StoreError> {
        let mut found = std::collections::BTreeMap::new();
        for profile in self.profiles.matching(query)? {
            found.insert(profile.call, Known::from(profile));
        }
        for record in self.wp.matching(query)? {
            found.entry(record.callsign).or_insert_with(|| Known::from(record));
        }
        Ok(found.into_values().collect())
    }

    pub(crate) fn categories(&self) -> Result<Vec<(String, usize)>, StoreError> {
        let mut counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for category in self
            .select(&message::Selection::Bulletins(None))?
            .iter()
            .filter_map(message::Header::category)
        {
            *counts.entry(category.to_ascii_uppercase()).or_default() += 1;
        }
        Ok(counts.into_iter().collect())
    }

    /// Create a new message and offer it to the forward partners it is
    /// addressed for.
    ///
    /// Runs the message through filters before storing.  Returns
    /// structured information about the outcome.  The message is
    /// stored, not routed: the caller rings the forward task's
    /// doorbell with [`forward`](Self::forward) afterwards, and if
    /// that never happens the task's own timer finds the message
    /// anyway (usrv-3gx).
    pub(crate) fn store(&self, outgoing: Outgoing) -> Result<SendResult, SendError> {
        let Outgoing { kind: msg_type, dst, bid, subject, body, attachments } = outgoing;
        let columns = dst.columns();
        let filter_result = self.config.filters.what_to_do(&filters::Message {
            kind: msg_type,
            from: self.operator.as_str(),
            to: &columns.to,
            at: &columns.at,
            bid: bid.as_ref(),
            subject: &subject,
            body: &body,
            length: body.len(),
        });

        let now = self.clock.now();
        let held = match filter_result {
            FilterResult::Reject => return Ok(SendResult::Rejected),
            FilterResult::Hold => true,
            FilterResult::Accept => false,
        };

        let header = message::New {
            msg_type,
            from: self.operator.as_str().into(),
            dst,
            bid,
            subject,
            created: now,
            attachments: attachments.iter().map(urf::mail::Attachment::descriptor).collect(),
            held,
        };

        let id = if attachments.is_empty() {
            self.messages.create_message(header.clone(), &body)?
        } else {
            let data: Vec<Vec<u8>> = attachments.iter().map(|a| a.data.to_vec()).collect();
            self.messages.create_message_with_attachments(header.clone(), &body, &data)?
        };
        if held {
            let (notice, text) =
                self.config.sysop.held(id, &header, urf::mail::sysop::Hold::Filter, now);
            self.messages.create_message(notice, &text)?;
            Ok(SendResult::Held(id))
        } else {
            Ok(SendResult::Saved(id))
        }
    }

    /// The forward task, to be told a message was stored.
    pub(crate) fn forward(&self) -> urf::mail::forward::Handle {
        self.forward.clone()
    }

    // ── Profile operations ─────────────────────────────────────

    /// Retrieve the user's profile.
    pub(crate) fn view_profile(&self) -> Result<user::Profile, StoreError> {
        let now = self.clock.now();
        self.profiles.get_or_create(&self.operator, now)
    }

    /// Update the user's display name.
    pub(crate) fn set_name(&self, name: &str) -> Result<(), StoreError> {
        let now = self.clock.now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.name = name.to_string();
        self.profiles.put(profile)?;
        self.wp_update(&wp::UpdateInfo { name: Some(name.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// Update the user's home BBS.
    pub(crate) fn set_homebbs(&self, homebbs: &message::At) -> Result<(), StoreError> {
        let now = self.clock.now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.homebbs = Some(homebbs.clone());
        self.profiles.put(profile)?;
        self.wp_update(
            &wp::UpdateInfo { homebbs: Some(homebbs.clone()), ..Default::default() },
            now,
        );
        Ok(())
    }

    /// Update the user's QTH (location).
    pub(crate) fn set_qth(&self, qth: &str) -> Result<(), StoreError> {
        let now = self.clock.now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.qth = qth.to_string();
        self.profiles.put(profile)?;
        self.wp_update(&wp::UpdateInfo { qth: Some(qth.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// Update the user's ZIP/postal code.
    pub(crate) fn set_zip(&self, zip: &str) -> Result<(), StoreError> {
        let now = self.clock.now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.zip = zip.to_string();
        self.profiles.put(profile)?;
        self.wp_update(&wp::UpdateInfo { zip: Some(zip.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// The date at this station, in UTC, as the message dates are.
    pub(crate) fn today(&self) -> jiff::civil::Date {
        self.clock.now().to_zoned(jiff::tz::TimeZone::UTC).date()
    }

    // ── Helpers ────────────────────────────────────────────────

    /// Best-effort WP update; errors are swallowed.
    fn wp_update(&self, info: &wp::UpdateInfo, now: Timestamp) {
        if let Err(e) = self.wp.update(&self.operator, wp::Type::User, info, now) {
            log::warn!("WP update for {}: {e}", self.operator);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Known {
    pub call: station::Callsign,
    pub name: String,
    pub homebbs: Option<message::At>,
    pub qth: String,
    pub zip: String,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Profile,
    WhitePages,
}

impl From<user::Profile> for Known {
    fn from(profile: user::Profile) -> Self {
        Self {
            call: profile.call,
            name: profile.name,
            homebbs: profile.homebbs,
            qth: profile.qth,
            zip: profile.zip,
            source: Source::Profile,
        }
    }
}

impl From<wp::Record> for Known {
    fn from(record: wp::Record) -> Self {
        Self {
            call: record.callsign,
            name: record.name,
            homebbs: record.first_homebbs,
            qth: record.first_qth,
            zip: record.first_zip,
            source: Source::WhitePages,
        }
    }
}

/// What SEND settled before the subject and body were asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Composition {
    pub kind: message::Type,
    pub dst: message::Destination,
    pub subject: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placed {
    pub at: message::At,
    pub from: HomeFrom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HomeFrom {
    User,
    WhitePages,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Taken<T> {
    Got(T),
    NotFound,
    NotYours,
}

/// Content of a read message.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MessageContent {
    pub header: message::Header,
    /// The message body text.
    pub body: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Read {
    Message(Box<MessageContent>),
    NotFound,
    NotYours,
}

#[derive(Debug, Clone)]
pub(crate) enum Attached {
    Data { descriptor: message::Attachment, bytes: Vec<u8> },
    NotFound,
    NotYours,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outgoing {
    pub kind: message::Type,
    pub dst: message::Destination,
    pub bid: Option<message::Bid>,
    pub subject: String,
    pub body: String,
    pub attachments: Vec<urf::mail::Attachment>,
}

impl Outgoing {
    pub(crate) fn text(
        kind: message::Type,
        dst: message::Destination,
        subject: &str,
        body: &str,
    ) -> Self {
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
pub(crate) enum Holding {
    Held(message::Id),
    AlreadyHeld(message::Id),
    Released(message::Id),
    NotHeld(message::Id),
    NotFound(message::Id),
}

/// Result of a kill operation.
#[derive(Debug, Clone)]
pub(crate) enum KillResult {
    /// Message was successfully killed.
    Killed(message::Id),
    NotYours,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UnkillResult {
    Unkilled(message::Id),
    NotYours,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeliverResult {
    Delivered(message::Id),
    NotYours,
    NotTraffic,
}

/// Result of a send (create message) operation.
#[derive(Debug, Clone)]
pub(crate) enum SendResult {
    /// Message was accepted and saved.
    Saved(message::Id),
    /// Message was held for review (filter matched).
    Held(message::Id),
    /// Message was rejected by a filter.
    Rejected,
}

/// A live forward task for tests, with one partner and nothing to
/// connect to.
///
/// The BBS creates messages through the forward task, so a test that
/// sends needs a real one; `Unattached` refuses the outgoing call it
/// will eventually try to place, which is all a store-level test needs.
#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;
    use urf::test_util::password_hash;

    pub(crate) struct TestBbs {
        pub(crate) bbs: Bbs,
        pub(crate) messages: message_store::Handle,
        pub(crate) wp: urf::store::wp::Handle,
        pub(crate) identity: urf::identity::Local,
    }

    pub(crate) fn bbs(call: &str, sysop: bool, config: BbsConfig) -> TestBbs {
        let memory = std::path::Path::new(":memory:");
        let messages = message_store::Handle::open(memory, &urf::test_util::test_call()).unwrap();
        let profiles = profile::Handle::open(memory).unwrap();
        let wp = urf::store::wp::Handle::open(memory).unwrap();
        let hadr = hadr();
        let identity: urf::identity::Local =
            urf::identity::Local::new(urf::identity::store::Handle::in_memory());
        let forward = forward_for(&messages, &profiles, &wp, &hadr);
        let bbs = Bbs::new(
            station::Callsign::of(call).unwrap(),
            sysop,
            Mail {
                messages: messages.clone(),
                profiles: profiles.clone(),
                wp: wp.clone(),
                forward,
                config,
                clock: Clock::fixed(NOW),
            },
        )
        .unwrap();
        TestBbs { bbs, messages, wp, identity }
    }

    /// The moment every test BBS believes it is.
    pub(crate) const NOW: Timestamp = Timestamp::constant(1_700_000_000, 0);

    pub(crate) fn bbs_config() -> BbsConfig {
        BbsConfig {
            operator: None,
            data_dir: std::path::PathBuf::new(),
            otp_keyphrase: None,
            filters: urf::config::MailFilterConfig::default(),
            session_timeout: std::time::Duration::from_secs(300),
            sysop: urf::mail::sysop::Address::default(),
            password_hash: password_hash(),
            isp_gateway: false,
        }
    }

    pub(crate) fn hadr() -> urf::store::hadr::Handle {
        urf::store::hadr::Handle::open(std::path::Path::new(":memory:")).unwrap()
    }

    pub(crate) fn forward_for(
        messages: &message_store::Handle,
        _profiles: &profile::Handle,
        _wp: &urf::store::wp::Handle,
        _hadr: &urf::store::hadr::Handle,
    ) -> urf::mail::forward::Handle {
        let (commands, received) = tokio::sync::mpsc::channel(16);
        tokio::spawn(scheduling(messages.clone(), received));
        urf::mail::forward::Handle::new(commands)
    }

    fn w1aw() -> urf::types::station::Id {
        urf::types::station::Id::try_from("W1AW").unwrap()
    }

    fn partner() -> urf::config::ForwardRemoteConfig {
        urf::config::ForwardRemoteConfig {
            to_calls: vec!["W1AW".into()],
            ..urf::config::ForwardRemoteConfig::new(w1aw())
        }
    }

    fn queued_for(
        messages: &message_store::Handle,
        ids: &[urf::types::message::Id],
    ) -> urf::mail::forward::Queuing {
        use urf::mail::forward::Queued;
        let now = jiff::Timestamp::constant(1_700_000_000, 0);
        let queued = ids
            .iter()
            .map(|&id| match messages.get_header(id) {
                Ok(Some(header)) if !header.killed => {
                    let _ = messages.enqueue_for_remotes(id, vec![w1aw()], now);
                    Queued::Queued(id)
                }
                _ => Queued::NotFound(id),
            })
            .collect();
        urf::mail::forward::Queuing::Queued(queued)
    }

    fn received(
        messages: &message_store::Handle,
        delivery: urf::mail::Delivery,
    ) -> Result<urf::types::message::Id, urf::mail::forward::Rejection> {
        let urf::mail::Delivery { msg_type, from, dst, bid, subject, body, attachments } = delivery;
        let new = urf::types::message::New {
            msg_type,
            from,
            dst,
            bid,
            subject,
            created: jiff::Timestamp::constant(1_700_000_000, 0),
            attachments: attachments.iter().map(urf::mail::Attachment::descriptor).collect(),
            held: false,
        };
        let data: Vec<Vec<u8>> = attachments.iter().map(|a| a.data.to_vec()).collect();
        Ok(messages.create_message_with_attachments(new, &String::from_utf8_lossy(&body), &data)?)
    }

    fn routed(messages: &message_store::Handle) -> usize {
        let unrouted = messages.unrouted().unwrap_or_default();
        for id in &unrouted {
            let to_w1aw = messages
                .get_header(*id)
                .ok()
                .flatten()
                .is_some_and(|header| header.dst.columns().to.eq_ignore_ascii_case("W1AW"));
            let remotes = if to_w1aw { vec![w1aw()] } else { Vec::new() };
            let _ = messages.enqueue_and_mark_routed(
                *id,
                remotes,
                jiff::Timestamp::constant(1_700_000_000, 0),
            );
        }
        unrouted.len()
    }

    async fn scheduling(
        messages: message_store::Handle,
        mut received_commands: tokio::sync::mpsc::Receiver<urf::mail::forward::Command>,
    ) {
        use urf::mail::fbb::proposal::Disposition;
        use urf::mail::forward::Command;
        while let Some(command) = received_commands.recv().await {
            match command {
                Command::ReceiveMessage { delivery, reply } => {
                    let _ = reply.send(received(&messages, delivery));
                }
                Command::Dispositions { proposals, reply } => {
                    let decided = proposals
                        .iter()
                        .map(|proposal| match messages.has_bid(proposal.bid()) {
                            Ok(true) => Disposition::Reject,
                            _ => Disposition::Accept,
                        })
                        .collect();
                    let _ = reply.send(decided);
                }
                Command::RoutePending { reply } => {
                    let _ = reply.send(routed(&messages));
                }
                Command::Reroute { reply } => {
                    let _ = reply.send(Ok(routed(&messages)));
                }
                Command::IsPartner { remote, reply } => {
                    let _ = reply.send(remote == w1aw());
                }
                Command::TxQueue { reply, .. } => {
                    let _ = reply.send(Ok(Vec::new()));
                }
                Command::Partner { remote, reply } => {
                    let partner = (remote == w1aw()).then(|| urf::mail::forward::Partner {
                        config: std::sync::Arc::new(partner()),
                        queued: messages.pending_for_remote(&remote).map_or(0, |p| p.len()),
                    });
                    let _ = reply.send(Ok(partner));
                }
                Command::Partners { reply } => {
                    let _ = reply.send(Ok(Vec::new()));
                }
                Command::Offer { remote, reply } => {
                    let offer = (remote == w1aw())
                        .then(|| urf::mail::fbb::sid::Offer::to(Some(&partner())));
                    let _ = reply.send(offer);
                }
                Command::ForwardNow { remote, reply } => {
                    let called = if remote == w1aw() {
                        urf::mail::forward::Called::Started
                    } else {
                        urf::mail::forward::Called::NotAPartner
                    };
                    let _ = reply.send(called);
                }
                Command::QueueFor { remote, msg_ids, reply } => {
                    let queuing = if remote == w1aw() {
                        queued_for(&messages, &msg_ids)
                    } else {
                        urf::mail::forward::Queuing::NotAPartner
                    };
                    let _ = reply.send(Ok(queuing));
                }
                Command::RunHousekeeping { reply } => {
                    let _ = reply.send(urf::mail::forward::HousekeepingResult::default());
                }
                Command::SessionEnded { reply, .. } => {
                    let _ = reply.send(());
                }
                Command::ConfirmSent { .. } | Command::Reached { .. } => {}
            }
        }
    }
}

#[cfg(test)]
mod tests;
