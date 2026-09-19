// SPDX-License-Identifier: MIT

//! IMAP session application state — mailbox selection, message tracking.
//!
//! Pure state tracking with no protocol dependency.  The server module
//! drives `imap-next` and calls these methods to manage application state.
//!
//! ## Mailbox model
//!
//! - `INBOX` — personal messages for the authenticated user
//! - `Bulletins/<CATEGORY>` — bulletin messages by category
//!
//! ## UID mapping
//!
//! Message UIDs map directly to `message::Id` (stable, monotonic u32).
//! Sequence numbers are 1-based indices into the current mailbox snapshot.

use std::num::NonZeroU32;

use crate::store::StoreError;
use crate::types::{message, station};

/// A message in the selected mailbox snapshot.
#[derive(Debug, Clone)]
pub(crate) struct MailboxMessage {
    /// 1-based sequence number.
    pub seq: NonZeroU32,
    /// Message UID (= message::Id).
    pub uid: NonZeroU32,
    /// Message header from the store.
    pub header: message::Header,
    /// Whether this message is marked \Deleted in this session.
    pub deleted: bool,
}

/// IMAP session — tracks authenticated user, selected mailbox, messages.
pub(crate) struct Session {
    operator: Option<station::Callsign>,
    mailbox: Option<String>,
    messages: Vec<MailboxMessage>,
}

impl Session {
    pub fn new() -> Self {
        Self { operator: None, mailbox: None, messages: Vec::new() }
    }

    /// Whether the user is authenticated.
    pub fn is_authenticated(&self) -> bool {
        self.operator.is_some()
    }

    /// Whether a mailbox is selected.
    pub fn is_selected(&self) -> bool {
        self.mailbox.is_some()
    }

    /// Get the authenticated user's callsign.
    pub fn operator(&self) -> Option<&station::Callsign> {
        self.operator.as_ref()
    }

    /// Set the authenticated user.
    pub fn authenticate(&mut self, operator: station::Callsign) {
        self.operator = Some(operator);
    }

    /// Select a mailbox, replacing any current selection.
    pub fn select(&mut self, mailbox: String, messages: Vec<MailboxMessage>) {
        self.mailbox = Some(mailbox);
        self.messages = messages;
    }

    /// Get the current mailbox messages.
    pub fn messages(&self) -> &[MailboxMessage] {
        &self.messages
    }

    /// Set deleted flag by index.
    pub fn set_deleted_at(&mut self, idx: usize, deleted: bool) {
        if let Some(msg) = self.messages.get_mut(idx) {
            msg.deleted = deleted;
        }
    }

    /// Remove deleted messages, returning (sequence_number, message_id) pairs.
    pub fn expunge(&mut self) -> Vec<(NonZeroU32, message::Id)> {
        let mut expunged = Vec::new();
        let mut i = 0;
        while i < self.messages.len() {
            if self.messages[i].deleted {
                expunged.push((self.messages[i].seq, self.messages[i].header.id));
                self.messages.remove(i);
                // Renumber remaining messages.
                for j in i..self.messages.len() {
                    self.messages[j].seq = NonZeroU32::new((j + 1) as u32).unwrap();
                }
            } else {
                i += 1;
            }
        }
        expunged
    }

    /// Close the mailbox: expunge deleted messages and deselect.
    /// Returns the message IDs that were killed.
    pub fn close(&mut self) -> Vec<message::Id> {
        let expunged = self.expunge();
        self.mailbox = None;
        self.messages.clear();
        expunged.into_iter().map(|(_, id)| id).collect()
    }

    /// Resolve an IMAP sequence set against loaded messages.
    /// Returns indices into the messages vec.
    pub fn resolve_set(&self, ranges: &[(u32, u32)], uid_mode: bool) -> Vec<usize> {
        if self.messages.is_empty() {
            return Vec::new();
        }

        let mut indices = Vec::new();
        for &(lo, hi) in ranges {
            let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
            for (i, msg) in self.messages.iter().enumerate() {
                let val = if uid_mode { msg.uid.get() } else { msg.seq.get() };
                if val >= lo && val <= hi && !indices.contains(&i) {
                    indices.push(i);
                }
            }
        }
        indices
    }

    /// Get the max UID or max sequence number.
    pub fn max_value(&self, uid_mode: bool) -> u32 {
        if self.messages.is_empty() {
            return 0;
        }
        if uid_mode { self.messages.last().unwrap().uid.get() } else { self.messages.len() as u32 }
    }
}

/// Load messages for a mailbox from the store.
pub(crate) fn load_mailbox(
    messages: &crate::store::message::Handle,
    operator: &station::Callsign,
    mailbox: &str,
) -> Result<Vec<MailboxMessage>, StoreError> {
    let headers = if mailbox.eq_ignore_ascii_case("INBOX") {
        messages.list_for_user(operator, message::Id(0), 10_000)?
    } else if let Some(category) = mailbox.strip_prefix("Bulletins/") {
        messages.list_bulletins(category, message::Id(0), 10_000)?
    } else {
        Vec::new()
    };

    Ok(headers
        .into_iter()
        .enumerate()
        .map(|(i, header)| {
            let uid = NonZeroU32::new(header.id.0).unwrap_or(NonZeroU32::MIN);
            MailboxMessage {
                seq: NonZeroU32::new((i + 1) as u32).unwrap(),
                uid,
                header,
                deleted: false,
            }
        })
        .collect())
}

/// List available mailboxes (INBOX + bulletin categories).
pub(crate) fn list_mailboxes(
    messages: &crate::store::message::Handle,
) -> Result<Vec<String>, StoreError> {
    let headers = messages.all_headers()?;
    let categories = crate::apps::ftp::bulletin_categories(&headers);
    let mut mailboxes = vec!["INBOX".to_string()];
    for cat in categories {
        mailboxes.push(format!("Bulletins/{cat}"));
    }
    Ok(mailboxes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::who;

    fn test_header(id: u32, from: &str, to: &str, subject: &str) -> message::Header {
        message::Header {
            id: message::Id(id),
            msg_type: message::Type::Personal,
            from: from.to_string(),
            to: to.to_string(),
            at: String::new(),
            bid: String::new(),
            subject: subject.to_string(),
            body_length: 0,
            created: jiff::Timestamp::from_second(1_700_000_000).unwrap(),
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
    }

    fn test_msg(id: u32, seq: u32) -> MailboxMessage {
        MailboxMessage {
            seq: NonZeroU32::new(seq).unwrap(),
            uid: NonZeroU32::new(id).unwrap(),
            header: test_header(id, "N7LEM", "W1AW", &format!("msg {id}")),
            deleted: false,
        }
    }

    // ── Session state ────────────────────────────────────────

    #[test]
    fn new_session_is_unauthenticated() {
        let s = Session::new();
        assert!(!s.is_authenticated());
        assert!(!s.is_selected());
        assert!(s.operator().is_none());
    }

    #[test]
    fn authenticate_sets_user() {
        let mut s = Session::new();
        s.authenticate(who("N7LEM"));
        assert!(s.is_authenticated());
        assert_eq!(s.operator().map(|o| o.as_str()), Some("N7LEM"));
    }

    #[test]
    fn select_sets_mailbox() {
        let mut s = Session::new();
        s.authenticate(who("N7LEM"));
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2)]);
        assert!(s.is_selected());
        assert_eq!(s.messages().len(), 2);
    }

    // ── resolve_set ──────────────────────────────────────────

    #[test]
    fn resolve_set_seq_mode() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2), test_msg(30, 3)]);
        let indices = s.resolve_set(&[(1, 2)], false);
        assert_eq!(indices, vec![0, 1]);
    }

    #[test]
    fn resolve_set_uid_mode() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2), test_msg(30, 3)]);
        let indices = s.resolve_set(&[(20, 30)], true);
        assert_eq!(indices, vec![1, 2]);
    }

    #[test]
    fn resolve_set_reversed_range() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2)]);
        let indices = s.resolve_set(&[(2, 1)], false);
        assert_eq!(indices, vec![0, 1]);
    }

    #[test]
    fn resolve_set_empty_mailbox() {
        let s = Session::new();
        let indices = s.resolve_set(&[(1, 5)], false);
        assert!(indices.is_empty());
    }

    #[test]
    fn resolve_set_no_duplicates() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2)]);
        // Overlapping ranges should not produce duplicate indices.
        let indices = s.resolve_set(&[(1, 2), (1, 1)], false);
        assert_eq!(indices, vec![0, 1]);
    }

    // ── max_value ────────────────────────────────────────────

    #[test]
    fn max_value_seq_mode() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2), test_msg(30, 3)]);
        assert_eq!(s.max_value(false), 3);
    }

    #[test]
    fn max_value_uid_mode() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2), test_msg(30, 3)]);
        assert_eq!(s.max_value(true), 30);
    }

    #[test]
    fn max_value_empty() {
        let s = Session::new();
        assert_eq!(s.max_value(false), 0);
        assert_eq!(s.max_value(true), 0);
    }

    // ── expunge ──────────────────────────────────────────────

    #[test]
    fn expunge_removes_deleted_and_renumbers() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2), test_msg(30, 3)]);
        s.set_deleted_at(1, true); // msg 20

        let expunged = s.expunge();
        assert_eq!(expunged.len(), 1);
        assert_eq!(expunged[0].0.get(), 2); // seq number
        assert_eq!(expunged[0].1, message::Id(20)); // message id

        // Remaining messages should be renumbered.
        assert_eq!(s.messages().len(), 2);
        assert_eq!(s.messages()[0].seq.get(), 1);
        assert_eq!(s.messages()[0].uid.get(), 10);
        assert_eq!(s.messages()[1].seq.get(), 2);
        assert_eq!(s.messages()[1].uid.get(), 30);
    }

    #[test]
    fn expunge_no_deleted_is_noop() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2)]);
        let expunged = s.expunge();
        assert!(expunged.is_empty());
        assert_eq!(s.messages().len(), 2);
    }

    #[test]
    fn expunge_all_deleted() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2)]);
        s.set_deleted_at(0, true);
        s.set_deleted_at(1, true);
        let expunged = s.expunge();
        assert_eq!(expunged.len(), 2);
        assert!(s.messages().is_empty());
    }

    // ── close ────────────────────────────────────────────────

    #[test]
    fn close_expunges_and_deselects() {
        let mut s = Session::new();
        s.authenticate(who("N7LEM"));
        s.select("INBOX".into(), vec![test_msg(10, 1), test_msg(20, 2)]);
        s.set_deleted_at(0, true);

        let killed = s.close();
        assert_eq!(killed, vec![message::Id(10)]);
        assert!(!s.is_selected());
        assert!(s.messages().is_empty());
        // Still authenticated after close.
        assert!(s.is_authenticated());
    }

    // ── set_deleted_at ───────────────────────────────────────

    #[test]
    fn set_deleted_at_out_of_range_is_noop() {
        let mut s = Session::new();
        s.select("INBOX".into(), vec![test_msg(10, 1)]);
        s.set_deleted_at(99, true); // out of range
        assert!(!s.messages()[0].deleted);
    }

    // ── load_mailbox ─────────────────────────────────────────

    #[test]
    fn load_inbox_returns_personal_messages() {
        let store = crate::store::message::Handle::open(std::path::Path::new(":memory:")).unwrap();

        let hdr = test_header(0, "W1AW", "N7LEM", "Hello");
        store.create_message(hdr, "body text").unwrap();

        let msgs = load_mailbox(&store, &who("N7LEM"), "INBOX").unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].header.from, "W1AW");
        assert_eq!(msgs[0].header.to, "N7LEM");
        assert_eq!(msgs[0].seq.get(), 1);
    }

    #[test]
    fn load_mailbox_bulletin_category() {
        let store = crate::store::message::Handle::open(std::path::Path::new(":memory:")).unwrap();

        let mut hdr = test_header(0, "W1AW", "WX", "Weather report");
        hdr.msg_type = message::Type::Bulletin;
        store.create_message(hdr, "wx data").unwrap();

        let msgs = load_mailbox(&store, &who("N7LEM"), "Bulletins/WX").unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].header.subject, "Weather report");
    }

    #[test]
    fn load_mailbox_unknown_returns_empty() {
        let store = crate::store::message::Handle::open(std::path::Path::new(":memory:")).unwrap();
        let msgs = load_mailbox(&store, &who("N7LEM"), "Nonexistent").unwrap();
        assert!(msgs.is_empty());
    }

    // ── list_mailboxes ───────────────────────────────────────

    #[test]
    fn list_mailboxes_includes_inbox_and_categories() {
        let store = crate::store::message::Handle::open(std::path::Path::new(":memory:")).unwrap();

        let mut hdr = test_header(0, "W1AW", "WX", "Weather");
        hdr.msg_type = message::Type::Bulletin;
        store.create_message(hdr, "wx").unwrap();

        let mut hdr = test_header(0, "W1AW", "DX", "DX spot");
        hdr.msg_type = message::Type::Bulletin;
        store.create_message(hdr, "dx").unwrap();

        let mailboxes = list_mailboxes(&store).unwrap();
        assert!(mailboxes.contains(&"INBOX".to_string()));
        assert!(mailboxes.contains(&"Bulletins/WX".to_string()));
        assert!(mailboxes.contains(&"Bulletins/DX".to_string()));
    }

    #[test]
    fn list_mailboxes_empty_store() {
        let store = crate::store::message::Handle::open(std::path::Path::new(":memory:")).unwrap();
        let mailboxes = list_mailboxes(&store).unwrap();
        assert_eq!(mailboxes, vec!["INBOX"]);
    }
}
