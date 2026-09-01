// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! BBS controller — the "C" in MVC.
//!
//! [`Bbs`] orchestrates BBS operations on the model (message and profile
//! stores).  Methods take parsed, validated arguments and return structured
//! data.  The controller is unaware of the UI medium; formatting and
//! command parsing are the responsibility of [`super::Ui`] implementations.

use crate::mail::BbsConfig;
use crate::mail::filters::{self, FilterResult};
use crate::store::profile::Store as _;
use crate::store::wp::Store as _;
use crate::store::{StoreError, message as message_store, profile};
use crate::types::{message, user, wp};
use jiff::Timestamp;

/// BBS controller — per-session state plus store handles.
///
/// Each interactive or web session that needs BBS functionality creates
/// its own `Bbs` instance.  The session is "in BBS mode" because it holds
/// this struct (typestate pattern).
///
/// Methods return structured data, not formatted strings.  The [`super::Ui`]
/// trait implementations are responsible for rendering results into the
/// appropriate medium (text, HTML, etc.).
pub struct Bbs {
    /// Callsign of the logged-in user.
    call: String,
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
    wp: crate::store::wp::Handle,
    /// BBS configuration (sysop calls, filters, etc.).
    config: BbsConfig,
}

impl Bbs {
    /// Create a new BBS controller for the given callsign.
    ///
    /// Records the login in the profile store.  The UI can then query
    /// [`count_new`](Self::count_new) and [`is_sysop`](Self::is_sysop)
    /// to render a welcome message appropriate for its medium.
    pub fn new(
        call: &str,
        messages: message_store::Handle,
        profiles: profile::Handle,
        wp: crate::store::wp::Handle,
        config: BbsConfig,
    ) -> Self {
        let call_upper = call.to_ascii_uppercase();
        let is_sysop = config.sysop_calls.iter().any(|s| s.eq_ignore_ascii_case(&call_upper));

        // Record login in profile store.
        let now = Timestamp::now();
        let _ = profiles.record_login(&call_upper, now);

        Self {
            call: call_upper,
            is_sysop,
            last_listed: message::Id(0),
            last_read: message::Id(0),
            messages,
            profiles,
            wp,
            config,
        }
    }

    /// The callsign of the logged-in user.
    pub fn call(&self) -> &str {
        &self.call
    }

    /// Whether the user has sysop privileges.
    pub fn is_sysop(&self) -> bool {
        self.is_sysop
    }

    /// List all message headers (non-killed), optionally limited.
    ///
    /// Updates `last_listed` to the highest ID returned.
    pub fn list_all(&mut self, limit: usize) -> Result<Vec<message::Header>, StoreError> {
        let mut headers: Vec<_> =
            self.messages.all_headers()?.into_iter().filter(|h| !h.killed).collect();
        if limit > 0 && headers.len() > limit {
            headers.drain(..headers.len() - limit);
        }
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
        }
        Ok(headers)
    }

    /// List personal messages for the current user.
    pub fn list_mine(&mut self) -> Result<Vec<message::Header>, StoreError> {
        let headers = self.messages.list_for_user(&self.call, message::Id(0), 1000)?;
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
        }
        Ok(headers)
    }

    /// Read a message by ID.
    pub fn read(&mut self, id: message::Id) -> Result<MessageContent, StoreError> {
        let header = self.messages.get_header(id)?;
        let header = match header {
            Some(h) => h,
            None => return Ok(MessageContent { header: None, body: String::new() }),
        };
        let body = self.messages.read_body(id)?;
        self.last_read = id;

        // Mark personal messages as read.
        if header.msg_type == message::Type::Personal && header.to.eq_ignore_ascii_case(&self.call)
        {
            let _ = self.messages.mark_read(id);
        }

        Ok(MessageContent { header: Some(header), body })
    }

    /// Kill (delete) a message by ID.
    pub fn kill(&mut self, id: message::Id) -> Result<KillResult, StoreError> {
        match self.messages.kill_message(id, &self.call, self.is_sysop) {
            Ok(()) => Ok(KillResult::Killed(id)),
            Err(e) => Err(e),
        }
    }

    /// Count new (unread) personal messages for the current user.
    pub fn count_new(&self) -> Result<usize, StoreError> {
        self.messages.count_new_for(&self.call)
    }

    /// Total message count.
    pub fn message_count(&self) -> Result<usize, StoreError> {
        self.messages.message_count()
    }

    /// List new messages since the last list operation.
    pub fn list_new(&mut self) -> Result<Vec<message::Header>, StoreError> {
        let headers = self.messages.list_all(self.last_listed, 100)?;
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
        }
        Ok(headers)
    }

    /// List bulletin messages, optionally filtered by category.
    pub fn list_bulletins(&mut self, category: &str) -> Result<Vec<message::Header>, StoreError> {
        let headers = self.messages.list_bulletins(category, message::Id(0), 100)?;
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
        }
        Ok(headers)
    }

    /// List messages from a specific callsign.
    pub fn list_from(&mut self, call: &str) -> Result<Vec<message::Header>, StoreError> {
        let from_upper = call.to_ascii_uppercase();
        let mut headers: Vec<_> = self
            .messages
            .all_headers()?
            .into_iter()
            .filter(|h| !h.killed && h.from.eq_ignore_ascii_case(&from_upper))
            .rev()
            .take(100)
            .collect();
        headers.reverse();
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
        }
        Ok(headers)
    }

    /// List messages to a specific callsign.
    pub fn list_to(&mut self, call: &str) -> Result<Vec<message::Header>, StoreError> {
        let headers = self.messages.list_for_user(call, message::Id(0), 100)?;
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
        }
        Ok(headers)
    }

    /// List messages at a specific BBS.
    pub fn list_at_bbs(&mut self, bbs: &str) -> Result<Vec<message::Header>, StoreError> {
        let bbs_upper = bbs.to_ascii_uppercase();
        let mut headers: Vec<_> = self
            .messages
            .all_headers()?
            .into_iter()
            .filter(|h| !h.killed && h.at.eq_ignore_ascii_case(&bbs_upper))
            .rev()
            .take(100)
            .collect();
        headers.reverse();
        if let Some(last) = headers.last() {
            self.last_listed = last.id;
        }
        Ok(headers)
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

    /// Create and store a new message.
    ///
    /// Runs the message through filters before storing.  Returns
    /// structured information about the outcome.
    pub fn send(
        &mut self,
        msg_type: message::Type,
        to: &str,
        at: &str,
        subject: &str,
        body: &str,
    ) -> Result<SendResult, StoreError> {
        let type_char = filters::msg_type_to_char(msg_type);
        let filter_result = filters::check_all_filters(
            &self.config.filter_config,
            type_char,
            &self.call,
            to,
            at,
            "",
            subject,
            body,
            body.len(),
        );

        let held = match filter_result {
            FilterResult::Reject => return Ok(SendResult::Rejected),
            FilterResult::Hold => true,
            FilterResult::Accept => false,
        };

        let header = message::Header {
            id: message::Id(0),
            msg_type,
            from: self.call.clone(),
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
            held,
            delivered: false,
        };

        let id = self.messages.create_message(header, body)?;
        if held { Ok(SendResult::Held(id)) } else { Ok(SendResult::Saved(id)) }
    }

    // ── Profile operations ─────────────────────────────────────

    /// Retrieve the user's profile.
    pub fn view_profile(&self) -> Result<user::Profile, StoreError> {
        let now = Self::now();
        self.profiles.get_or_create(&self.call, now)
    }

    /// Update the user's display name.
    pub fn set_name(&self, name: &str) -> Result<(), StoreError> {
        let now = Self::now();
        let mut profile = self.profiles.get_or_create(&self.call, now)?;
        profile.name = name.to_string();
        self.profiles.put(profile)?;
        self.wp_update(&wp::UpdateInfo { name: Some(name.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// Update the user's home BBS.
    pub fn set_homebbs(&self, homebbs: &str) -> Result<(), StoreError> {
        let now = Self::now();
        let mut profile = self.profiles.get_or_create(&self.call, now)?;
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
        let mut profile = self.profiles.get_or_create(&self.call, now)?;
        profile.qth = qth.to_string();
        self.profiles.put(profile)?;
        self.wp_update(&wp::UpdateInfo { qth: Some(qth.to_string()), ..Default::default() }, now);
        Ok(())
    }

    /// Update the user's ZIP/postal code.
    pub fn set_zip(&self, zip: &str) -> Result<(), StoreError> {
        let now = Self::now();
        let mut profile = self.profiles.get_or_create(&self.call, now)?;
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
    pub fn set_password(&self, password: &str) -> Result<(), StoreError> {
        let now = Self::now();
        // Ensure profile row exists before setting credential columns.
        self.profiles.get_or_create(&self.call, now)?;
        crate::apps::auth::set_password(&self.profiles, &self.call, password)
    }

    // ── Helpers ────────────────────────────────────────────────

    fn now() -> Timestamp {
        Timestamp::now()
    }

    /// Best-effort WP update; errors are swallowed.
    fn wp_update(&self, info: &wp::UpdateInfo, now: Timestamp) {
        if self.wp.enabled().unwrap_or(false) {
            let ts = now.as_second() as u64;
            if let Err(e) = self.wp.update(&self.call, wp::Type::User, info, ts) {
                log::warn!("WP update for {}: {e}", self.call);
            }
        }
    }
}

/// Content of a read message.
#[derive(Debug, Clone)]
pub struct MessageContent {
    /// The message header, or `None` if the message was not found.
    pub header: Option<message::Header>,
    /// The message body text.
    pub body: String,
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

    fn test_config() -> BbsConfig {
        BbsConfig {
            data_dir: std::path::PathBuf::new(),
            sysop_calls: vec!["SYSOP".to_string()],
            otp_keyphrase: None,
            filter_config: FilterConfig::default(),
            session_timeout: std::time::Duration::from_secs(300),
        }
    }

    fn test_bbs(call: &str) -> (Bbs, message_store::Handle) {
        let (messages, profiles, wp) = test_stores();
        let bbs = Bbs::new(call, messages.clone(), profiles, wp, test_config());
        (bbs, messages)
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

    #[test]
    fn new_uppercases_callsign() {
        let (bbs, _) = test_bbs("n7lem");
        assert_eq!(bbs.call(), "N7LEM");
    }

    #[test]
    fn sysop_detected_case_insensitive() {
        let (bbs, _) = test_bbs("sysop");
        assert!(bbs.is_sysop());
    }

    #[test]
    fn non_sysop() {
        let (bbs, _) = test_bbs("N7LEM");
        assert!(!bbs.is_sysop());
    }

    // ── list_all ─────────────────────────────────────────────

    #[test]
    fn list_all_empty() {
        let (mut bbs, _) = test_bbs("N7LEM");
        let headers = bbs.list_all(0).unwrap();
        assert!(headers.is_empty());
    }

    #[test]
    fn list_all_returns_non_killed() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "hi");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Weather", "wx");

        let headers = bbs.list_all(0).unwrap();
        assert_eq!(headers.len(), 2);
    }

    #[test]
    fn list_all_with_limit() {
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

    #[test]
    fn list_mine_filters_by_user() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "For me", "hi");
        seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "Not mine", "hi");

        let headers = bbs.list_mine().unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].subject, "For me");
    }

    // ── read ─────────────────────────────────────────────────

    #[test]
    fn read_message() {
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

        let content = bbs.read(id).unwrap();
        assert!(content.header.is_some());
        assert_eq!(content.header.as_ref().unwrap().subject, "Hello");
        assert_eq!(content.body, "body text");
    }

    #[test]
    fn read_nonexistent() {
        let (mut bbs, _) = test_bbs("N7LEM");
        let content = bbs.read(message::Id(999)).unwrap();
        assert!(content.header.is_none());
    }

    #[test]
    fn read_personal_marks_read() {
        let (mut bbs, store) = test_bbs("N7LEM");
        let id =
            seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "body");

        bbs.read(id).unwrap();
        let hdr = store.get_header(id).unwrap().unwrap();
        assert!(hdr.read);
    }

    // ── kill ─────────────────────────────────────────────────

    #[test]
    fn kill_own_message() {
        let (mut bbs, store) = test_bbs("N7LEM");
        let id = seed_message(&store, message::Type::Personal, "N7LEM", "W1AW", "", "Mine", "body");

        let result = bbs.kill(id).unwrap();
        assert!(matches!(result, KillResult::Killed(killed_id) if killed_id == id));
    }

    // ── send ─────────────────────────────────────────────────

    #[test]
    fn send_personal_accepted() {
        let (mut bbs, _) = test_bbs("N7LEM");
        let result = bbs.send(message::Type::Personal, "W1AW", "", "Hello", "body text").unwrap();
        assert!(matches!(result, SendResult::Saved(_)));
    }

    #[test]
    fn send_rejected_by_filter() {
        let (messages, profiles, wp) = test_stores();
        let mut config = test_config();
        config.filter_config.rej_to = vec!["BANNED".to_string()];
        let mut bbs = Bbs::new("N7LEM", messages, profiles, wp, config);

        let result = bbs.send(message::Type::Personal, "BANNED", "", "Hello", "body").unwrap();
        assert!(matches!(result, SendResult::Rejected));
    }

    #[test]
    fn send_held_by_filter() {
        let (messages, profiles, wp) = test_stores();
        let mut config = test_config();
        config.filter_config.hold_to = vec!["SUSPECT".to_string()];
        let mut bbs = Bbs::new("N7LEM", messages, profiles, wp, config);

        let result = bbs.send(message::Type::Personal, "SUSPECT", "", "Hello", "body").unwrap();
        assert!(matches!(result, SendResult::Held(_)));
    }

    // ── count_new ────────────────────────────────────────────

    #[test]
    fn count_new_messages() {
        let (bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Unread", "body");

        let count = bbs.count_new().unwrap();
        assert_eq!(count, 1);
    }

    // ── message_count ────────────────────────────────────────

    #[test]
    fn message_count() {
        let (bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "Hello", "body");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Weather", "body");

        assert_eq!(bbs.message_count().unwrap(), 2);
    }

    // ── list_bulletins ───────────────────────────────────────

    #[test]
    fn list_bulletins_by_category() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "", "Rain", "body");
        seed_message(&store, message::Type::Bulletin, "W1AW", "DX", "", "DX spot", "body");

        let headers = bbs.list_bulletins("WX").unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].subject, "Rain");
    }

    // ── list_from ────────────────────────────────────────────

    #[test]
    fn list_from_filters_by_sender() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "From W1AW", "body");
        seed_message(&store, message::Type::Personal, "K1ABC", "N7LEM", "", "From K1ABC", "body");

        let headers = bbs.list_from("W1AW").unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].from, "W1AW");
    }

    // ── list_to ──────────────────────────────────────────────

    #[test]
    fn list_to_filters_by_recipient() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Personal, "W1AW", "N7LEM", "", "To me", "body");
        seed_message(&store, message::Type::Personal, "W1AW", "K1ABC", "", "To them", "body");

        let headers = bbs.list_to("N7LEM").unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].subject, "To me");
    }

    // ── list_at_bbs ──────────────────────────────────────────

    #[test]
    fn list_at_bbs() {
        let (mut bbs, store) = test_bbs("N7LEM");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "NOAM", "At NOAM", "body");
        seed_message(&store, message::Type::Bulletin, "W1AW", "WX", "EUR", "At EUR", "body");

        let headers = bbs.list_at_bbs("NOAM").unwrap();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].subject, "At NOAM");
    }

    // ── profile operations ───────────────────────────────────

    #[test]
    fn view_profile() {
        let (bbs, _) = test_bbs("N7LEM");
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.call, "N7LEM");
    }

    #[test]
    fn set_name() {
        let (bbs, _) = test_bbs("N7LEM");
        bbs.set_name("Dan Cross").unwrap();
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.name, "Dan Cross");
    }

    #[test]
    fn set_homebbs() {
        let (bbs, _) = test_bbs("N7LEM");
        bbs.set_homebbs("N7LEM.#WA.USA.NOAM").unwrap();
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.homebbs, "N7LEM.#WA.USA.NOAM");
    }

    #[test]
    fn set_qth() {
        let (bbs, _) = test_bbs("N7LEM");
        bbs.set_qth("Seattle, WA").unwrap();
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.qth, "Seattle, WA");
    }

    #[test]
    fn set_zip() {
        let (bbs, _) = test_bbs("N7LEM");
        bbs.set_zip("98101").unwrap();
        let profile = bbs.view_profile().unwrap();
        assert_eq!(profile.zip, "98101");
    }

    #[test]
    fn set_password_and_verify() {
        let (bbs, _) = test_bbs("N7LEM");
        bbs.set_password("hunter2").unwrap();

        // Verify through core auth.
        assert!(crate::apps::auth::verify_password(&bbs.profiles, "N7LEM", "hunter2").unwrap());
        assert!(!crate::apps::auth::verify_password(&bbs.profiles, "N7LEM", "wrong").unwrap());
    }
}
