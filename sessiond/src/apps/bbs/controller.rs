// SPDX-License-Identifier: MIT

//! BBS controller — the "C" in MVC.
//!
//! [`Bbs`] orchestrates BBS operations on the model (message and profile
//! stores).  Methods take parsed, validated arguments and return structured
//! data.  The controller is unaware of the UI medium; formatting and
//! command parsing are the responsibility of [`super::Ui`] implementations.

use crate::core::services::forward::{ForwardError, ForwardHandle};
use crate::mail::BbsConfig;
use crate::mail::filters::{self, FilterResult};
use crate::store::{StoreError, message as message_store, profile};
use crate::types::{message, station, user, wp};
use jiff::Timestamp;

/// Why a send did not happen.
///
/// A message goes to the store through the forward task, so either the
/// store refused it or the task is gone.
#[derive(Debug)]
pub enum SendError {
    /// The store could not hold it.
    Store(StoreError),
    /// The forward task is unreachable, so nothing was stored.
    Forward(ForwardError),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(e) => e.fmt(f),
            Self::Forward(e) => e.fmt(f),
        }
    }
}

impl From<StoreError> for SendError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

impl From<ForwardError> for SendError {
    fn from(e: ForwardError) -> Self {
        Self::Forward(e)
    }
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
    identity: std::sync::Arc<dyn crate::identity::Identity>,
    /// Last message ID returned by a list operation.
    last_listed: message::Id,
    /// Last message ID read (for next/previous navigation).
    last_read: message::Id,
    /// Message store handle (cloned, channel-based).
    messages: message_store::Handle,
    /// Profile store handle (cloned, channel-based).
    profiles: profile::Handle,
    /// White Pages store handle (for profile cross-updates).
    wp: crate::store::wp::Handle,
    /// The forward task, which is how a message gets created.
    ///
    /// Not the store: a message this station composes has to be
    /// offered to the forward partners it is addressed for, and the
    /// task that owns the forward engine is what does both (usrv-3gx).
    forward: ForwardHandle,
    /// The message being composed, from SEND until its body is done.
    composing: Option<Composition>,
    password_change: Option<String>,
    /// BBS configuration (sysop calls, filters, etc.).
    config: BbsConfig,
}

impl Bbs {
    /// Create a new BBS controller for the given callsign.
    ///
    /// Records the login in the profile store.  The UI can then query
    /// [`count_new`](Self::count_new) and [`is_sysop`](Self::is_sysop)
    /// to render a welcome message appropriate for its medium.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        operator: station::Callsign,
        is_sysop: bool,
        identity: std::sync::Arc<dyn crate::identity::Identity>,
        messages: message_store::Handle,
        profiles: profile::Handle,
        wp: crate::store::wp::Handle,
        forward: ForwardHandle,
        config: BbsConfig,
    ) -> Self {
        // Record login in profile store.
        let now = Timestamp::now();
        let _ = profiles.record_login(&operator, now);

        Self {
            operator,
            is_sysop,
            identity,
            last_listed: message::Id(0),
            last_read: message::Id(0),
            composing: None,
            password_change: None,
            messages,
            profiles,
            wp,
            forward,
            config,
        }
    }

    /// Begin composing a message: SEND has said whom to and of what
    /// kind, and the subject and body follow line by line.
    pub fn change_password(&mut self, password: String) {
        self.password_change = Some(password);
    }

    pub fn take_password_change(&mut self) -> Option<String> {
        self.password_change.take()
    }

    pub fn compose(&mut self, kind: message::Type, to: String, at: String) {
        self.composing = Some(Composition { kind, to, at, subject: None });
    }

    pub fn reply_to(&mut self, id: message::Id) -> Result<Taken<Composition>, StoreError> {
        let content = match self.read(id)? {
            Read::Message(content) => content,
            Read::NotFound => return Ok(Taken::NotFound),
            Read::NotYours => return Ok(Taken::NotYours),
        };
        let subject = if content.header.subject.to_ascii_uppercase().starts_with("RE:") {
            content.header.subject.clone()
        } else {
            format!("Re: {}", content.header.subject)
        };
        let composition = Composition {
            kind: message::Type::Personal,
            to: content.header.from.clone(),
            at: String::new(),
            subject: Some(subject),
        };
        self.composing = Some(composition.clone());
        Ok(Taken::Got(composition))
    }

    pub fn copy_to(&mut self, id: message::Id, to: &str) -> Result<Taken<SendResult>, SendError> {
        let content = match self.read(id)? {
            Read::Message(content) => content,
            Read::NotFound => return Ok(Taken::NotFound),
            Read::NotYours => return Ok(Taken::NotYours),
        };
        let sent = self.store(
            message::Type::Personal,
            &to.to_ascii_uppercase(),
            "",
            &content.header.subject,
            &content.body,
        )?;
        Ok(Taken::Got(sent))
    }

    /// The composition SEND began, taken by whoever collects it.
    pub fn take_composition(&mut self) -> Option<Composition> {
        self.composing.take()
    }

    /// The callsign of the logged-in user.
    pub fn operator(&self) -> &station::Callsign {
        &self.operator
    }

    /// Where `O` reaches a person, when the station runs a talk
    /// service to reach one at.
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

    /// List all message headers (non-killed), optionally limited.
    ///
    /// Updates `last_listed` to the highest ID returned.
    fn shown(&self, header: &message::Header) -> bool {
        !header.killed && header.readable_by(&self.operator, self.is_sysop)
    }

    /// The messages `which` selects, of those the user may see, in
    /// id order.  The store is asked now, so a query stays true as
    /// the store changes between commands.
    pub fn select(&self, which: &message::Selection) -> Result<Vec<message::Header>, StoreError> {
        let all: Vec<message::Header> =
            self.messages.all_headers()?.into_iter().filter(|h| self.shown(h)).collect();
        Ok(self.pick(which, &all))
    }

    fn pick(&self, which: &message::Selection, all: &[message::Header]) -> Vec<message::Header> {
        use message::Selection;
        let keep = |f: &dyn Fn(&message::Header) -> bool| -> Vec<message::Header> {
            all.iter().filter(|h| f(h)).cloned().collect()
        };
        let now = Timestamp::now();
        match which {
            Selection::All => all.to_vec(),
            Selection::New => keep(&|h| h.id > self.last_listed),
            Selection::Mine => keep(&|h| h.to.eq_ignore_ascii_case(self.operator.as_str())),
            Selection::Ids(ids) => keep(&|h| ids.contains(&h.id)),
            Selection::From(call) => keep(&|h| h.from.eq_ignore_ascii_case(call)),
            Selection::To(call) => keep(&|h| h.to.eq_ignore_ascii_case(call)),
            Selection::At(bbs) => keep(&|h| h.at.eq_ignore_ascii_case(bbs)),
            Selection::Kind(kind) => keep(&|h| h.msg_type == *kind),
            Selection::Status(status) => keep(&|h| h.status() == *status),
            Selection::Bulletins(category) => keep(&|h| {
                h.msg_type == message::Type::Bulletin
                    && category.as_ref().is_none_or(|c| h.to.eq_ignore_ascii_case(c))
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

    /// A listing was shown: NEW is what comes after its last message.
    pub fn listed(&mut self, headers: &[message::Header]) {
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
        }
    }

    pub fn list_all(&mut self, limit: usize) -> Result<Vec<message::Header>, StoreError> {
        let which = if limit > 0 {
            message::Selection::Last(limit, Box::new(message::Selection::All))
        } else {
            message::Selection::All
        };
        self.list(&which)
    }

    /// The messages `which` selects, listed: NEW is what follows.
    pub fn list(&mut self, which: &message::Selection) -> Result<Vec<message::Header>, StoreError> {
        let headers = self.select(which)?;
        self.listed(&headers);
        Ok(headers)
    }

    /// List personal messages for the current user.
    pub fn list_mine(&mut self) -> Result<Vec<message::Header>, StoreError> {
        self.list(&message::Selection::Mine)
    }

    /// Read a message by ID.
    pub fn read(&mut self, id: message::Id) -> Result<Read, StoreError> {
        let header = self.messages.get_header(id)?;
        let header = match header {
            Some(h) => h,
            None => return Ok(Read::NotFound),
        };
        if !header.readable_by(&self.operator, self.is_sysop) {
            return Ok(Read::NotYours);
        }
        let body = self.messages.read_body(id)?;
        self.last_read = id;

        // Mark personal messages as read.
        if header.msg_type == message::Type::Personal
            && header.to.eq_ignore_ascii_case(self.operator.as_str())
        {
            let _ = self.messages.mark_read(id);
        }

        Ok(Read::Message(Box::new(MessageContent { header, body })))
    }

    /// Kill (delete) a message by ID: the sysop may kill any, an
    /// operator their own.
    pub fn kill(&mut self, id: message::Id) -> Result<KillResult, StoreError> {
        let header = self
            .messages
            .get_header(id)?
            .ok_or_else(|| StoreError::Logic(format!("message {id} not found")))?;
        let own = header.from.eq_ignore_ascii_case(self.operator.as_str())
            || header.to.eq_ignore_ascii_case(self.operator.as_str());
        if !(self.is_sysop || own) {
            return Err(StoreError::Logic("Not authorized to kill this message.".into()));
        }
        self.messages.kill_message(id)?;
        Ok(KillResult::Killed(id))
    }

    /// Count new (unread) personal messages for the current user.
    pub fn count_new(&self) -> Result<usize, StoreError> {
        self.messages.count_new_for(self.operator.as_str())
    }

    /// Total message count.
    pub fn message_count(&self) -> Result<usize, StoreError> {
        self.messages.message_count()
    }

    /// List new messages since the last list operation.
    pub fn list_new(&mut self) -> Result<Vec<message::Header>, StoreError> {
        self.list(&message::Selection::New)
    }

    /// List bulletin messages, optionally filtered by category.
    pub fn list_bulletins(&mut self, category: &str) -> Result<Vec<message::Header>, StoreError> {
        let category = (!category.is_empty()).then(|| category.to_ascii_uppercase());
        self.list(&message::Selection::Bulletins(category))
    }

    /// List messages from a specific callsign.
    pub fn known(&self, operator: &station::Callsign) -> Result<Option<Known>, StoreError> {
        if let Some(profile) = self.profiles.get(operator)?
            && !profile.is_blank()
        {
            return Ok(Some(Known::from(profile)));
        }
        Ok(self.wp.lookup(operator.as_str())?.map(Known::from))
    }

    pub fn white_pages_enabled(&self) -> bool {
        self.wp.enabled().unwrap_or(false)
    }

    pub fn white_pages(&self, call: &str) -> Result<Option<wp::Record>, StoreError> {
        self.wp.lookup(&call.to_ascii_uppercase())
    }

    pub fn known_by(&self, query: &crate::store::Query) -> Result<Vec<Known>, StoreError> {
        let mut found = std::collections::BTreeMap::new();
        for profile in self.profiles.matching(query)? {
            found.insert(profile.call.to_ascii_uppercase(), Known::from(profile));
        }
        for record in self.wp.matching(query)? {
            found
                .entry(record.callsign.to_ascii_uppercase())
                .or_insert_with(|| Known::from(record));
        }
        Ok(found.into_values().collect())
    }

    pub fn categories(&self) -> Result<Vec<(String, usize)>, StoreError> {
        let mut counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for header in self.select(&message::Selection::Bulletins(None))? {
            *counts.entry(header.to.to_ascii_uppercase()).or_default() += 1;
        }
        Ok(counts.into_iter().collect())
    }

    pub fn list_from(&mut self, call: &str) -> Result<Vec<message::Header>, StoreError> {
        self.list(&message::Selection::From(call.to_ascii_uppercase()))
    }

    /// List messages to a specific callsign.
    pub fn list_to(&mut self, call: &str) -> Result<Vec<message::Header>, StoreError> {
        self.list(&message::Selection::To(call.to_ascii_uppercase()))
    }

    /// List messages at a specific BBS.
    pub fn list_at_bbs(&mut self, bbs: &str) -> Result<Vec<message::Header>, StoreError> {
        self.list(&message::Selection::At(bbs.to_ascii_uppercase()))
    }

    /// List messages by status character (K=killed, H=held, F=forwarded, N=new).
    pub fn list_by_status(&mut self, status: char) -> Result<Vec<message::Header>, StoreError> {
        let target = message::Status::from_char(status);
        let mut headers: Vec<_> = self
            .messages
            .all_headers()?
            .into_iter()
            .filter(|h| target == Some(h.status()))
            .rev()
            .take(100)
            .collect();
        headers.reverse();
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
        }
        Ok(headers)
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
    pub fn store(
        &mut self,
        msg_type: message::Type,
        to: &str,
        at: &str,
        subject: &str,
        body: &str,
    ) -> Result<SendResult, SendError> {
        let type_char = filters::msg_type_to_char(msg_type);
        let filter_result = self.config.filter_config.what_to_do(&filters::Message {
            kind: type_char,
            from: self.operator.as_str(),
            to,
            at,
            bid: "",
            subject,
            body,
            length: body.len(),
        });

        let now = Timestamp::now();
        let held = match filter_result {
            FilterResult::Reject => return Ok(SendResult::Rejected),
            FilterResult::Hold => true,
            FilterResult::Accept => false,
        };

        let header = message::Header {
            id: message::Id(0),
            msg_type,
            from: self.operator.to_string(),
            to: to.to_string(),
            at: at.to_string(),
            bid: String::new(),
            subject: subject.to_string(),
            body_length: body.len(),
            created: now,
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held,
            delivered: false,
        };

        let id = self.messages.create_message(header.clone(), body)?;
        if held {
            let (notice, text) = self.config.sysop.held(id, &header, now);
            self.messages.create_message(notice, &text)?;
            Ok(SendResult::Held(id))
        } else {
            Ok(SendResult::Saved(id))
        }
    }

    /// The forward task, to be told a message was stored.
    pub fn forward(&self) -> ForwardHandle {
        self.forward.clone()
    }

    // ── Profile operations ─────────────────────────────────────

    /// Retrieve the user's profile.
    pub fn view_profile(&self) -> Result<user::Profile, StoreError> {
        let now = Self::now();
        self.profiles.get_or_create(&self.operator, now)
    }

    /// Update the user's display name.
    pub fn set_name(&self, name: &str) -> Result<(), StoreError> {
        let now = Self::now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.name = name.to_string();
        self.profiles.put(profile)?;
        self.wp_update(&wp::UpdateInfo { name: Some(name.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// Update the user's home BBS.
    pub fn set_homebbs(&self, homebbs: &str) -> Result<(), StoreError> {
        let now = Self::now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.homebbs = homebbs.to_string();
        self.profiles.put(profile)?;
        self.wp_update(
            &wp::UpdateInfo { homebbs: Some(homebbs.to_string()), ..Default::default() },
            now,
        );
        Ok(())
    }

    /// Update the user's QTH (location).
    pub fn set_qth(&self, qth: &str) -> Result<(), StoreError> {
        let now = Self::now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.qth = qth.to_string();
        self.profiles.put(profile)?;
        self.wp_update(&wp::UpdateInfo { qth: Some(qth.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// Update the user's ZIP/postal code.
    pub fn set_zip(&self, zip: &str) -> Result<(), StoreError> {
        let now = Self::now();
        let mut profile = self.profiles.get_or_create(&self.operator, now)?;
        profile.zip = zip.to_string();
        self.profiles.put(profile)?;
        self.wp_update(&wp::UpdateInfo { zip: Some(zip.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// Update the user's password.
    ///
    /// Sets both the Argon2id hash (for IMAP/POP3/SMTP) and SRP
    /// credentials (for Telnet SRP login) via the unified
    /// credential store.
    pub fn identity(&self) -> &std::sync::Arc<dyn crate::identity::Identity> {
        &self.identity
    }

    // ── Helpers ────────────────────────────────────────────────

    fn now() -> Timestamp {
        Timestamp::now()
    }

    /// Best-effort WP update; errors are swallowed.
    fn wp_update(&self, info: &wp::UpdateInfo, now: Timestamp) {
        if self.wp.enabled().unwrap_or(false) {
            let ts = now.as_second() as u64;
            if let Err(e) = self.wp.update(self.operator.as_str(), wp::Type::User, info, ts) {
                log::warn!("WP update for {}: {e}", self.operator);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub call: String,
    pub name: String,
    pub homebbs: String,
    pub qth: String,
    pub zip: String,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Profile,
    WhitePages,
}

impl From<user::Profile> for Known {
    fn from(profile: user::Profile) -> Self {
        Self {
            call: profile.call.to_string(),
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
pub struct Composition {
    pub kind: message::Type,
    pub to: String,
    pub at: String,
    pub subject: Option<String>,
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

/// Result of a kill operation.
#[derive(Debug, Clone)]
pub enum KillResult {
    /// Message was successfully killed.
    Killed(message::Id),
}

/// Result of a send (create message) operation.
#[derive(Debug, Clone)]
pub enum SendResult {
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

    pub(crate) fn forward_for(
        messages: &message_store::Handle,
        profiles: &profile::Handle,
        wp: &crate::store::wp::Handle,
    ) -> ForwardHandle {
        let remote = crate::types::config::ForwardRemoteConfig {
            id: Some(crate::types::station::Id::try_from("W1AW").unwrap()),
            enabled: true,
            to_calls: vec!["W1AW".to_string()],
            ..Default::default()
        };
        crate::apps::forward::task::spawn_forward_task(
            crate::mail::ForwardEngine::new(vec![remote], "N7LEM".to_string()),
            crate::mail::HousekeepingConfig::default(),
            messages.clone(),
            profiles.clone(),
            wp.clone(),
            None,
            std::sync::Arc::new(crate::core::transport::Unattached),
            crate::types::station::Id::try_from("N7LEM").unwrap(),
            tokio_util::sync::CancellationToken::new(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::filters::FilterConfig;
    use std::path::Path;

    fn test_stores() -> (message_store::Handle, profile::Handle, crate::store::wp::Handle) {
        let messages = message_store::Handle::open(Path::new(":memory:")).unwrap();
        let profiles = profile::Handle::open(Path::new(":memory:")).unwrap();
        let wp = crate::store::wp::Handle::open(Path::new(":memory:"), false).unwrap();
        (messages, profiles, wp)
    }

    fn test_identity() -> std::sync::Arc<dyn crate::identity::Identity> {
        std::sync::Arc::new(
            crate::identity::Local::new(crate::identity::store::Handle::in_memory()).unwrap(),
        )
    }

    fn test_config() -> BbsConfig {
        BbsConfig {
            operator: None,
            data_dir: std::path::PathBuf::new(),
            otp_keyphrase: None,
            filter_config: FilterConfig::default(),
            session_timeout: std::time::Duration::from_secs(300),
            sysop: Default::default(),
        }
    }

    /// A BBS with a live forward task behind it, one partner
    /// configured, and nothing to connect to.
    ///
    /// The task is real, so a send goes through the same create-and-route
    /// the daemon does and a test can ask the store what was queued.
    fn test_bbs(call: &str) -> (Bbs, message_store::Handle) {
        test_bbs_as(call, false)
    }

    fn who(text: &str) -> station::Callsign {
        station::Callsign::of(text).unwrap()
    }

    fn test_bbs_as(call: &str, sysop: bool) -> (Bbs, message_store::Handle) {
        let (messages, profiles, wp) = test_stores();
        let forward = tests_support::forward_for(&messages, &profiles, &wp);
        let bbs = Bbs::new(
            who(call),
            sysop,
            test_identity(),
            messages.clone(),
            profiles,
            wp,
            forward,
            test_config(),
        );
        (bbs, messages)
    }

    #[tokio::test]
    async fn a_held_message_is_noticed_to_sysop_or_to_the_station_callsign() {
        for (to_the_call, noticed) in [(false, "SYSOP"), (true, "N7LEM")] {
            let mut station = crate::test_util::test_config_with_bbs();
            let mail = station.services.as_mut().and_then(|s| s.bbs.as_mut()).unwrap();
            mail.filters.bad_words = vec!["spam".into()];
            mail.sys_messages_to_sysop = to_the_call;
            let (messages, profiles, wp) = test_stores();
            let forward = tests_support::forward_for(&messages, &profiles, &wp);
            let mut bbs = Bbs::new(
                who("KZ2X"),
                false,
                test_identity(),
                messages.clone(),
                profiles,
                wp,
                forward,
                BbsConfig {
                    data_dir: test_config().data_dir,
                    ..BbsConfig::from_station_config(&station).unwrap()
                },
            );

            let held =
                bbs.store(message::Type::Personal, "VK2DOT", "", "Offer", "cheap spam").unwrap();

            assert!(matches!(held, SendResult::Held(message::Id(1))), "{held:?}");
            let notice = messages.get_header(message::Id(2)).unwrap().expect("a notice");
            assert_eq!(
                (notice.from.as_str(), notice.to.as_str(), notice.subject.as_str()),
                ("SYSTEM", noticed, "Held message 1")
            );
            assert_eq!(
                messages.read_body(message::Id(2)).unwrap(),
                "Held message 1\nFrom KZ2X to VK2DOT: Offer\n"
            );
        }
    }

    fn seed_message(
        store: &message_store::Handle,
        msg_type: message::Type,
        from: &str,
        to: &str,
        at: &str,
        subject: &str,
        body: &str,
    ) -> message::Id {
        let hdr = message::Header {
            id: message::Id(0),
            msg_type,
            from: from.to_string(),
            to: to.to_string(),
            at: at.to_string(),
            bid: String::new(),
            subject: subject.to_string(),
            body_length: body.len(),
            created: Timestamp::now(),
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        };
        store.create_message(hdr, body).unwrap()
    }

    // ── Constructor ──────────────────────────────────────────

    #[tokio::test]
    async fn new_uppercases_callsign() {
        let (bbs, _) = test_bbs("n7lem");
        assert_eq!(bbs.call(), "N7LEM");
    }

    #[tokio::test]
    async fn a_sysop_is_whoever_the_caller_said_is_one() {
        let (bbs, _) = test_bbs_as("sysop", true);
        assert!(bbs.is_sysop());
    }

    #[tokio::test]
    async fn non_sysop() {
        let (bbs, _) = test_bbs("N7LEM");
        assert!(!bbs.is_sysop());
    }

    // ── list_all ─────────────────────────────────────────────

    #[tokio::test]
    async fn list_all_empty() {
        let (mut bbs, _) = test_bbs("N7LEM");
        let headers = bbs.list_all(0).unwrap();
        assert!(headers.is_empty());
    }

    #[tokio::test]
    async fn list_all_returns_non_killed() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "hi");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Weather", "wx");

        let headers = bbs.list_all(0).unwrap();
        assert_eq!(headers.len(), 2);
    }

    #[tokio::test]
    async fn list_all_with_limit() {
        let (mut bbs, store) = test_bbs("N7LEM");
        for i in 0..5 {
            seed_message(
                &store,
                message::Type::Bulletin,
                "W1AW",
                "WX",
                "",
                &format!("msg {i}"),
                "body",
            );
        }
        let headers = bbs.list_all(3).unwrap();
        assert_eq!(headers.len(), 3);
        // Should return the LAST 3.
        assert_eq!(headers[0].subject, "msg 2");
    }

    // ── list_mine ────────────────────────────────────────────

    #[tokio::test]
    async fn list_mine_filters_by_user() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "For me", "hi");
        seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Not mine", "hi");

        let headers = bbs.list_mine().unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].subject, "For me");
    }

    #[tokio::test]
    async fn mail_reaches_the_operator_whatever_ssid_they_arrive_on() {
        let (mut bbs, store) = test_bbs("N7LEM-7");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "For me", "hi");
        seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Not mine", "hi");

        let headers = bbs.list_mine().unwrap();
        assert_eq!(
            headers.iter().map(|h| h.subject.as_str()).collect::<Vec<_>>(),
            ["For me"],
            "an SSID says which station an operator called from, not who they are"
        );
    }

    // ── read ─────────────────────────────────────────────────

    #[tokio::test]
    async fn read_message() {
        let (mut bbs, store) = test_bbs("N7LEM");
        let id = seed_message(
            &store,
            message::Type::Personal,
            "W1AW",
            "N7LEM",
            "",
            "Hello",
            "body text",
        );

        let Read::Message(content) = bbs.read(id).unwrap() else { panic!() };
        assert_eq!(content.header.subject, "Hello");
        assert_eq!(content.body, "body text");
    }

    #[tokio::test]
    async fn read_nonexistent() {
        let (mut bbs, _) = test_bbs("N7LEM");
        assert_eq!(bbs.read(message::Id(999)).unwrap(), Read::NotFound);
    }

    #[tokio::test]
    async fn someone_elses_personal_message_is_neither_shown_nor_listed() {
        let (mut bbs, store) = test_bbs("N7LEM");
        let theirs =
            seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Theirs", "secret");
        seed_message(&store, message::Type::Personal, "N7LEM", "K1ABC", "", "Mine out", "hi");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Mine in", "hi");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "WW", "Weather", "wx");

        assert_eq!(bbs.read(theirs).unwrap(), Read::NotYours);
        let subjects = |headers: Vec<message::Header>| {
            headers.into_iter().map(|h| h.subject).collect::<Vec<_>>()
        };
        assert_eq!(subjects(bbs.list_all(0).unwrap()), ["Mine out", "Mine in", "Weather"]);
        assert_eq!(subjects(bbs.list_to("K1ABC").unwrap()), ["Mine out"]);
        assert_eq!(subjects(bbs.list_from("W1AW").unwrap()), ["Mine in", "Weather"]);
        assert_eq!(subjects(bbs.list_at_bbs("WW").unwrap()), ["Weather"]);
    }

    #[tokio::test]
    async fn the_sysop_reads_and_lists_everything() {
        let (mut bbs, store) = test_bbs_as("SYSOP", true);
        let theirs =
            seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Theirs", "secret");

        let Read::Message(content) = bbs.read(theirs).unwrap() else { panic!() };
        assert_eq!(content.body, "secret");
        assert_eq!(bbs.list_all(0).unwrap().len(), 1);
        assert_eq!(bbs.list_to("K1ABC").unwrap().len(), 1);
    }

    #[tokio::test]
    async fn read_personal_marks_read() {
        let (mut bbs, store) = test_bbs("N7LEM");
        let id =
            seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "body");

        bbs.read(id).unwrap();
        let hdr = store.get_header(id).unwrap().unwrap();
        assert!(hdr.read);
    }

    // ── kill ─────────────────────────────────────────────────

    #[tokio::test]
    async fn kill_own_message() {
        let (mut bbs, store) = test_bbs("N7LEM");
        let id = seed_message(&store, message::Type::Personal, "N7LEM", "W1AW", "", "Mine", "body");

        let result = bbs.kill(id).unwrap();
        assert!(matches!(result, KillResult::Killed(killed_id) if killed_id == id));
    }

    #[tokio::test]
    async fn another_operators_message_is_the_sysops_to_kill_and_not_ours() {
        let (mut bbs, store) = test_bbs("N7LEM");
        let id =
            seed_message(&store, message::Type::Personal, "VK2DOT", "W1AW", "", "Theirs", "body");
        assert_eq!(bbs.kill(id).unwrap_err().to_string(), "Not authorized to kill this message.");
        assert!(!store.get_header(id).unwrap().unwrap().killed);

        let (mut sysop, store) = test_bbs_as("N7LEM", true);
        let id =
            seed_message(&store, message::Type::Personal, "VK2DOT", "W1AW", "", "Theirs", "body");
        assert!(matches!(sysop.kill(id).unwrap(), KillResult::Killed(k) if k == id));
        assert!(store.get_header(id).unwrap().unwrap().killed);
    }

    // ── send ─────────────────────────────────────────────────

    #[tokio::test]
    async fn send_personal_accepted() {
        let (mut bbs, _) = test_bbs("N7LEM");
        let result = bbs.store(message::Type::Personal, "W1AW", "", "Hello", "body text").unwrap();
        assert!(matches!(result, SendResult::Saved(_)));
    }

    #[tokio::test]
    async fn send_rejected_by_filter() {
        let (messages, profiles, wp) = test_stores();
        let mut config = test_config();
        config.filter_config.rej_to = vec!["BANNED".to_string()];
        let forward = tests_support::forward_for(&messages, &profiles, &wp);
        let mut bbs =
            Bbs::new(who("N7LEM"), false, test_identity(), messages, profiles, wp, forward, config);

        let result = bbs.store(message::Type::Personal, "BANNED", "", "Hello", "body").unwrap();
        assert!(matches!(result, SendResult::Rejected));
    }

    #[tokio::test]
    async fn send_held_by_filter() {
        let (messages, profiles, wp) = test_stores();
        let mut config = test_config();
        config.filter_config.hold_to = vec!["SUSPECT".to_string()];
        let forward = tests_support::forward_for(&messages, &profiles, &wp);
        let mut bbs =
            Bbs::new(who("N7LEM"), false, test_identity(), messages, profiles, wp, forward, config);

        let result = bbs.store(message::Type::Personal, "SUSPECT", "", "Hello", "body").unwrap();
        assert!(matches!(result, SendResult::Held(_)));
    }

    /// A message composed here is offered to the partner it is
    /// addressed for, not merely stored.
    ///
    /// This is what usrv-3gx was: the BBS created the message straight
    /// in the store, the send queue stayed empty, and the forward timer
    /// found nothing to send for ever.
    #[tokio::test]
    async fn a_message_sent_here_is_queued_for_its_partner() {
        let (mut bbs, store) = test_bbs("N7LEM");
        let partner = crate::types::station::Id::try_from("W1AW").unwrap();
        assert!(
            store.pending_for_remote(&partner).unwrap().is_empty(),
            "nothing is queued before the send"
        );

        let result = bbs.store(message::Type::Personal, "W1AW", "", "Hello", "body text").unwrap();
        let SendResult::Saved(id) = result else {
            panic!("expected the message to be saved, got {result:?}");
        };
        bbs.forward().route_pending().await.unwrap();

        assert_eq!(
            store.pending_for_remote(&partner).unwrap(),
            vec![id],
            "the message this station composed is queued for W1AW"
        );
    }

    /// A message nobody rang the doorbell for is still routed, because
    /// the store remembers that it has not been considered.
    ///
    /// This is what the doorbell buys over routing at the call site: a
    /// producer that forgets, or a daemon that died between storing and
    /// routing, costs the delay until the next scan rather than the
    /// message.
    #[tokio::test]
    async fn a_message_stored_behind_the_forward_task_is_routed_on_the_next_scan() {
        let (messages, profiles, wp) = test_stores();
        let forward = tests_support::forward_for(&messages, &profiles, &wp);
        let partner = crate::types::station::Id::try_from("W1AW").unwrap();

        // Straight into the store, as any other producer might, with
        // nothing told about it.
        let id = seed_message(
            &messages,
            message::Type::Personal,
            "N7LEM",
            "W1AW",
            "",
            "Unannounced",
            "body",
        );
        assert!(
            messages.pending_for_remote(&partner).unwrap().is_empty(),
            "nothing is queued while nobody has looked"
        );

        assert_eq!(forward.route_pending().await.unwrap(), 1, "one to consider");
        assert_eq!(
            messages.pending_for_remote(&partner).unwrap(),
            vec![id],
            "the scan found it and queued it"
        );

        // And it is not weighed twice.
        assert_eq!(forward.route_pending().await.unwrap(), 0);
    }

    /// And one for nobody in particular is stored and queued nowhere.
    #[tokio::test]
    async fn a_message_for_a_local_user_is_queued_for_no_one() {
        let (mut bbs, store) = test_bbs("N7LEM");
        let partner = crate::types::station::Id::try_from("W1AW").unwrap();

        let result = bbs.store(message::Type::Personal, "N7LEM", "", "To myself", "body").unwrap();
        assert!(matches!(result, SendResult::Saved(_)));
        assert!(
            store.pending_for_remote(&partner).unwrap().is_empty(),
            "a message for a local user goes to no partner"
        );
    }

    // ── count_new ────────────────────────────────────────────

    #[tokio::test]
    async fn count_new_messages() {
        let (bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Unread", "body");

        let count = bbs.count_new().unwrap();
        assert_eq!(count, 1);
    }

    // ── message_count ────────────────────────────────────────

    #[tokio::test]
    async fn message_count() {
        let (bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "body");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Weather", "body");

        assert_eq!(bbs.message_count().unwrap(), 2);
    }

    // ── list_bulletins ───────────────────────────────────────

    #[tokio::test]
    async fn list_bulletins_by_category() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Rain", "body");
        seed_message(&store, message::Type::Bulletin, "W1AW", "DX", "", "DX spot", "body");

        let headers = bbs.list_bulletins("WX").unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].subject, "Rain");
    }

    // ── list_from ────────────────────────────────────────────

    #[tokio::test]
    async fn list_from_filters_by_sender() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "From W1AW", "body");
        seed_message(&store, message::Type::Personal, "K1ABC", "N7LEM", "", "From K1ABC", "body");

        let headers = bbs.list_from("W1AW").unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].from, "W1AW");
    }

    // ── list_to ──────────────────────────────────────────────

    #[tokio::test]
    async fn list_to_filters_by_recipient() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "To me", "body");
        seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "To them", "body");

        let headers = bbs.list_to("N7LEM").unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].subject, "To me");
    }

    // ── list_at_bbs ──────────────────────────────────────────

    #[tokio::test]
    async fn list_at_bbs() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "NOAM", "At NOAM", "body");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "EUR", "At EUR", "body");

        let headers = bbs.list_at_bbs("NOAM").unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].subject, "At NOAM");
    }

    // ── profile operations ───────────────────────────────────

    #[tokio::test]
    async fn view_profile() {
        let (bbs, _) = test_bbs("N7LEM");
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.call.as_str(), "N7LEM");
    }

    #[tokio::test]
    async fn set_name() {
        let (bbs, _) = test_bbs("N7LEM");
        bbs.set_name("Dan Cross").unwrap();
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.name, "Dan Cross");
    }

    #[tokio::test]
    async fn set_homebbs() {
        let (bbs, _) = test_bbs("N7LEM");
        bbs.set_homebbs("N7LEM.#WA.USA.NOAM").unwrap();
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.homebbs, "N7LEM.#WA.USA.NOAM");
    }

    #[tokio::test]
    async fn set_qth() {
        let (bbs, _) = test_bbs("N7LEM");
        bbs.set_qth("Seattle, WA").unwrap();
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.qth, "Seattle, WA");
    }

    #[tokio::test]
    async fn set_zip() {
        let (bbs, _) = test_bbs("N7LEM");
        bbs.set_zip("98101").unwrap();
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.zip, "98101");
    }

    #[tokio::test]
    async fn the_bbs_names_each_bulletin_category_and_how_much_is_in_it() {
        let (mut bbs, _messages) = test_bbs("K1ABC");
        for (to, subject) in
            [("ALL", "a notice"), ("ALL", "another notice"), ("SALE", "a radio"), ("NOAM", "a net")]
        {
            bbs.store(message::Type::Bulletin, to, "", subject, "body").unwrap();
        }
        bbs.store(message::Type::Personal, "K1ABC", "", "hello", "body").unwrap();

        assert_eq!(
            bbs.categories().unwrap(),
            vec![("ALL".to_owned(), 2), ("NOAM".to_owned(), 1), ("SALE".to_owned(), 1)],
            "categories come in order, personal mail is not one of them"
        );
    }

    #[tokio::test]
    async fn a_reversed_listing_shows_the_newest_first() {
        let (mut bbs, _messages) = test_bbs("K1ABC");
        for subject in ["first", "second", "third"] {
            bbs.store(message::Type::Personal, "K1ABC", "", subject, "body").unwrap();
        }
        let forwards: Vec<String> =
            bbs.list(&message::Selection::All).unwrap().into_iter().map(|h| h.subject).collect();
        assert_eq!(forwards, ["first", "second", "third"]);

        let backwards: Vec<String> = bbs
            .list(&message::Selection::Reversed(Box::new(message::Selection::All)))
            .unwrap()
            .into_iter()
            .map(|h| h.subject)
            .collect();
        assert_eq!(backwards, ["third", "second", "first"]);
    }

    #[tokio::test]
    async fn a_reply_goes_back_to_whoever_sent_it_under_the_same_subject() {
        let (mut bbs, _messages) = test_bbs("K1ABC");
        bbs.store(message::Type::Personal, "K1ABC", "", "a question", "body").unwrap();
        let sent = bbs.select(&message::Selection::All).unwrap();
        let id = sent[0].id;

        let Taken::Got(composing) = bbs.reply_to(id).unwrap() else {
            panic!("the message is there")
        };
        assert_eq!(
            composing,
            Composition {
                kind: message::Type::Personal,
                to: "K1ABC".to_owned(),
                at: String::new(),
                subject: Some("Re: a question".to_owned()),
            }
        );

        bbs.store(message::Type::Personal, "K1ABC", "", "Re: a question", "body").unwrap();
        let again = bbs.select(&message::Selection::All).unwrap();
        let Taken::Got(replied) = bbs.reply_to(again[1].id).unwrap() else { panic!("there too") };
        assert_eq!(
            replied.subject,
            Some("Re: a question".to_owned()),
            "a reply to a reply does not stack up Re:"
        );
    }

    #[tokio::test]
    async fn a_copy_goes_to_another_station_word_for_word() {
        let (mut bbs, _messages) = test_bbs("K1ABC");
        bbs.store(message::Type::Personal, "K1ABC", "", "a notice", "the body\nof it").unwrap();
        let id = bbs.select(&message::Selection::All).unwrap()[0].id;

        bbs.copy_to(id, "VK2DOT").unwrap();

        let all = bbs.select(&message::Selection::All).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].to, "VK2DOT");
        assert_eq!(all[1].subject, "a notice");
        assert_eq!(all[1].from, "K1ABC", "a copy is sent by whoever copied it");
        let Read::Message(read) = bbs.read(all[1].id).unwrap() else {
            panic!("a copy is a message")
        };
        assert_eq!(read.body, "the body\nof it");
    }

    #[tokio::test]
    async fn the_directory_answers_by_callsign_by_home_bbs_and_by_area() {
        use crate::store::Query;
        let (messages, profiles, wp) = test_stores();
        let known = |call: &str, homebbs: &str, zip: &str| {
            wp.update(
                call,
                crate::types::wp::Type::User,
                &crate::types::wp::UpdateInfo {
                    homebbs: Some(homebbs.into()),
                    zip: Some(zip.into()),
                    ..Default::default()
                },
                1,
            )
            .unwrap();
        };
        known("K1ABC", "W1AW.CT.USA.NOAM", "06111");
        known("N7LEM", "W1AW.CT.USA.NOAM", "98101");
        known("VK2DOT", "VK2AAA.NSW.AUS.OC", "2000");

        let forward = tests_support::forward_for(&messages, &profiles, &wp);
        let bbs = Bbs::new(
            who("K1ABC"),
            false,
            test_identity(),
            messages,
            profiles,
            wp,
            forward,
            test_config(),
        );

        let calls =
            |found: Vec<Known>| -> Vec<String> { found.into_iter().map(|k| k.call).collect() };
        assert_eq!(bbs.white_pages("k1abc").unwrap().unwrap().first_zip, "06111");
        assert!(bbs.white_pages("NOBODY").unwrap().is_none());
        assert_eq!(
            calls(bbs.known_by(&Query::HomeBbs("W1AW.CT.USA.NOAM".into())).unwrap()),
            ["K1ABC", "N7LEM"],
            "the whole home BBS names the stations at it"
        );
        assert_eq!(
            calls(bbs.known_by(&Query::HomeBbs("W1AW".into())).unwrap()),
            ["K1ABC", "N7LEM"],
            "and so does the BBS callsign alone"
        );
        assert!(
            bbs.known_by(&Query::HomeBbs("USA.NOAM".into())).unwrap().is_empty(),
            "an area is not a home BBS: /AT asks for one BBS"
        );
        assert_eq!(
            calls(bbs.known_by(&Query::Area("USA.NOAM".into())).unwrap()),
            ["K1ABC", "N7LEM"],
            "/HOME asks for an area"
        );
        assert_eq!(
            calls(bbs.known_by(&Query::Area("OC".into())).unwrap()),
            ["VK2DOT"],
            "a continent is an area like any other"
        );
        assert_eq!(calls(bbs.known_by(&Query::Zip("2000".into())).unwrap()), ["VK2DOT"]);
        assert!(bbs.known_by(&Query::Zip("99999".into())).unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_directory_answers_from_profiles_before_the_white_pages() {
        use crate::store::Query;
        let (messages, profiles, wp) = test_stores();
        let forward = tests_support::forward_for(&messages, &profiles, &wp);
        let bbs = Bbs::new(
            who("K1ABC"),
            false,
            test_identity(),
            messages,
            profiles,
            wp,
            forward,
            test_config(),
        );
        bbs.set_homebbs("KZ2X").unwrap();
        bbs.set_name("Dan").unwrap();

        let found = bbs.known_by(&Query::HomeBbs("KZ2X".into())).unwrap();
        assert_eq!(found.len(), 1, "the station said so itself: {found:?}");
        assert_eq!(found[0].call, "K1ABC");
        assert_eq!(found[0].name, "Dan");
        assert_eq!(found[0].source, Source::Profile);
    }
}
