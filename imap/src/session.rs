// SPDX-License-Identifier: ISC

//! IMAP session state: which user is logged in, which mailbox is selected,
//! and the messages in it.
//!
//! This module does not depend on the IMAP protocol.  The server module
//! drives `imap-next` and calls the functions here.
//!
//! ## Mailbox model
//!
//! - `INBOX` — messages in the authenticated user's own area
//! - `INBOX/SENT` — messages the authenticated user sent
//! - `<CATEGORY>` — bulletin messages by category
//!
//! ## UID mapping
//!
//! Message UIDs map directly to `message::Number` (stable, monotonic u32).
//! Sequence numbers are 1-based indices into the current mailbox snapshot.

use std::collections::HashSet;
use std::num::NonZeroU32;

use messagesd_client::Error;
use messagesd_client::message::{Requester, Scope};
use urf::station;
use urf_mail::message::{self, Area};
use userd_client::auth::Login;

/// A message in the selected mailbox snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MailboxMessage {
    /// Message UID (= message::Number).
    pub uid: NonZeroU32,
    /// Message header from the store.
    pub header: message::Header,
    /// Whether this message is marked \Deleted in this session.
    pub deleted: bool,
}

pub(crate) fn seq(index: usize) -> NonZeroU32 {
    NonZeroU32::MIN.saturating_add(u32::try_from(index).unwrap_or(u32::MAX))
}

pub(crate) fn uid_next(messages: &[MailboxMessage]) -> NonZeroU32 {
    messages.last().map_or(NonZeroU32::MIN, |m| m.uid.saturating_add(1))
}

pub(crate) fn first_unseen(messages: &[MailboxMessage]) -> Option<NonZeroU32> {
    messages.iter().position(|m| m.header.read_at.is_none()).map(seq)
}

pub(crate) fn unseen(messages: &[MailboxMessage]) -> u32 {
    u32::try_from(messages.iter().filter(|m| m.header.read_at.is_none()).count())
        .unwrap_or(u32::MAX)
}

const INBOX: &str = "INBOX";

pub(crate) fn name_of(area: &Area, user: &station::Callsign) -> String {
    with_top_level(area, user.as_str(), INBOX)
}

pub(crate) fn area_named(name: &str, user: &station::Callsign) -> Option<Area> {
    let area: Area = format!("/{name}").parse().ok()?;
    with_top_level(&area, INBOX, user.as_str()).parse().ok()
}

fn with_top_level(area: &Area, from: &str, to: &str) -> String {
    let mut levels: Vec<&str> = area.levels().collect();
    if let Some(top) = levels.first_mut()
        && *top == from
    {
        *top = to;
    }
    levels.join("/")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Selection {
    area: Area,
    access: Access,
}

/// An IMAP session: the authenticated user, the selected mailbox, and its
/// messages.
pub(crate) struct Session {
    operator: Option<(station::Callsign, Login)>,
    selected: Option<Selection>,
    messages: Vec<MailboxMessage>,
}

impl Session {
    pub(crate) fn new() -> Self {
        Self { operator: None, selected: None, messages: Vec::new() }
    }

    /// Whether the user is authenticated.
    pub(crate) fn is_authenticated(&self) -> bool {
        self.operator.is_some()
    }

    /// Whether a mailbox is selected.
    pub(crate) fn is_selected(&self) -> bool {
        self.selected.is_some()
    }

    pub(crate) fn is_writable(&self) -> bool {
        self.selected.as_ref().is_some_and(|selected| selected.access == Access::ReadWrite)
    }

    /// Get the authenticated user's callsign.
    pub(crate) fn operator(&self) -> Option<&station::Callsign> {
        self.operator.as_ref().map(|(operator, _)| operator)
    }

    pub(crate) fn requester(&self) -> Requester {
        self.operator.as_ref().map_or(Requester::Anonymous, |(operator, login)| {
            Requester::logged_in(*operator, login.sysop)
        })
    }

    /// Set the authenticated user.
    pub(crate) fn authenticate(&mut self, operator: station::Callsign, login: Login) {
        self.operator = Some((operator, login));
    }

    /// Select a mailbox, replacing any current selection.
    pub(crate) fn select(&mut self, area: Area, access: Access, messages: Vec<MailboxMessage>) {
        self.selected = Some(Selection { area, access });
        self.messages = messages;
    }

    pub(crate) fn deselect(&mut self) {
        self.selected = None;
        self.messages.clear();
    }

    pub(crate) fn selection(&self) -> Option<(&station::Callsign, &Area)> {
        Some((self.operator()?, &self.selected.as_ref()?.area))
    }

    pub(crate) fn names(&self, area: &Area, indices: &[usize]) -> Vec<message::Name> {
        indices
            .iter()
            .map(|&idx| message::Name { area: area.clone(), number: self.messages[idx].uid.into() })
            .collect()
    }

    pub(crate) fn drop_missing(&mut self, current: &[MailboxMessage]) -> Vec<NonZeroU32> {
        let current: HashSet<NonZeroU32> = current.iter().map(|message| message.uid).collect();
        self.remove(|message| !current.contains(&message.uid))
            .into_iter()
            .map(|(seq, _)| seq)
            .collect()
    }

    pub(crate) fn add_new(&mut self, current: Vec<MailboxMessage>) -> bool {
        let known = self.messages.len();
        let last = self.max_value(true);
        self.messages.extend(current.into_iter().filter(|message| message.uid.get() > last));
        self.messages.len() > known
    }

    /// Get the current mailbox messages.
    pub(crate) fn messages(&self) -> &[MailboxMessage] {
        &self.messages
    }

    pub(crate) fn deleted(&self) -> Vec<(usize, message::Id)> {
        let marked = self.messages.iter().enumerate().filter(|(_, message)| message.deleted);
        marked.map(|(idx, message)| (idx, message.header.id)).collect()
    }

    /// Set deleted flag by index.
    pub(crate) fn set_deleted_at(&mut self, idx: usize, deleted: bool) {
        if let Some(msg) = self.messages.get_mut(idx) {
            msg.deleted = deleted;
        }
    }

    pub(crate) fn set_read_at(&mut self, idx: usize, read_at: Option<jiff::Timestamp>) {
        if let Some(msg) = self.messages.get_mut(idx) {
            msg.header.read_at = read_at;
        }
    }

    /// Remove deleted messages, returning (sequence_number, message_id) pairs.
    pub(crate) fn expunge(&mut self) -> Vec<(NonZeroU32, message::Id)> {
        self.remove(|message| message.deleted)
    }

    fn remove(
        &mut self,
        unwanted: impl Fn(&MailboxMessage) -> bool,
    ) -> Vec<(NonZeroU32, message::Id)> {
        let mut removed = Vec::new();
        let mut kept = 0;
        self.messages.retain(|message| {
            if unwanted(message) {
                removed.push((seq(kept), message.header.id));
                return false;
            }
            kept += 1;
            true
        });
        removed
    }

    /// Close the mailbox: expunge deleted messages and deselect.
    /// Returns the message IDs that were killed.
    pub(crate) fn close(&mut self) -> Vec<message::Id> {
        let expunged = self.expunge();
        self.deselect();
        expunged.into_iter().map(|(_, id)| id).collect()
    }

    /// Resolve an IMAP sequence set against loaded messages.
    /// Returns indices into the messages vec.
    pub(crate) fn resolve_set(&self, ranges: &[(u32, u32)], uid_mode: bool) -> Vec<usize> {
        if self.messages.is_empty() {
            return Vec::new();
        }

        let mut indices = Vec::new();
        for &(lo, hi) in ranges {
            let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
            for (i, msg) in self.messages.iter().enumerate() {
                let val = if uid_mode { msg.uid.get() } else { seq(i).get() };
                if val >= lo && val <= hi && !indices.contains(&i) {
                    indices.push(i);
                }
            }
        }
        indices
    }

    /// Get the max UID or max sequence number.
    pub(crate) fn max_value(&self, uid_mode: bool) -> u32 {
        if uid_mode {
            self.messages.last().map_or(0, |m| m.uid.get())
        } else {
            self.messages.len().checked_sub(1).map_or(0, |last| seq(last).get())
        }
    }
}

pub(crate) fn keeps_seen(area: &Area, user: &station::Callsign) -> bool {
    area.is_of(user) && *area != Area::sent_by(user)
}

fn is_seen_by_its_sender(header: &message::Header, area: &Area, user: &station::Callsign) -> bool {
    let is_from_user = header.from.is(user.as_str());
    let is_to_user = header.dst.names(user.as_str());
    *area == Area::sent_by(user) || (area.is_of(user) && is_from_user && !is_to_user)
}

/// Load messages for a mailbox from the store.
pub(crate) async fn load_mailbox(
    messages: &messagesd_client::message::Handle,
    user: &station::Callsign,
    area: &Area,
) -> Result<Vec<MailboxMessage>, Error> {
    let scope = Scope { requester: Requester::User(*user), killed: false };
    let mut entries = messages.select(&message::Selection::Area(area.clone()), &scope).await?;
    entries.sort_by_key(|entry| entry.name.number);
    for message::Entry { header, .. } in &mut entries {
        if is_seen_by_its_sender(header, area, user) {
            header.read_at.get_or_insert(header.created);
        }
    }

    Ok(entries
        .into_iter()
        .map(|message::Entry { name, header }| MailboxMessage {
            uid: name.number.into(),
            header,
            deleted: false,
        })
        .collect())
}

/// List available mailboxes (INBOX, INBOX/SENT, those the user made and bulletin categories).
pub(crate) async fn list_mailboxes(
    messages: &messagesd_client::message::Handle,
    user: &station::Callsign,
) -> Result<Vec<Area>, Error> {
    let own = Area::of_user(user);
    let made = messages.made_areas(user, Requester::User(*user)).await?;
    let categories = messages.categories(None).await?;
    let bulletin_areas: Vec<Area> = categories
        .iter()
        .filter_map(|category| Area::addressed_to(&category.name))
        .filter(|area| *area != own)
        .filter(|area| area_named(&name_of(area, user), user).as_ref() == Some(area))
        .collect();
    let made_areas = made.into_iter().map(|made| made.area);
    Ok([own, Area::sent_by(user)].into_iter().chain(made_areas).chain(bulletin_areas).collect())
}

pub(crate) async fn find_mailbox(
    messages: &messagesd_client::message::Handle,
    user: &station::Callsign,
    name: &str,
) -> Result<Option<Area>, Error> {
    let Some(area) = area_named(name, user) else { return Ok(None) };
    let mailboxes = list_mailboxes(messages, user).await?;
    Ok(mailboxes.contains(&area).then_some(area))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Name {
    pub text: String,
    pub selectable: bool,
}

pub(crate) fn matching(mailboxes: &[Area], user: &station::Callsign, pattern: &str) -> Vec<Name> {
    if pattern.is_empty() {
        return vec![Name { text: String::new(), selectable: false }];
    }
    mailboxes
        .iter()
        .map(|area| name_of(area, user))
        .filter(|text| matches(pattern, text))
        .map(|text| Name { text, selectable: true })
        .collect()
}

fn matches(pattern: &str, name: &str) -> bool {
    let name = name.as_bytes();
    let mut reached = vec![false; name.len() + 1];
    reached[0] = true;
    for wanted in pattern.bytes() {
        let is_wildcard = matches!(wanted, b'*' | b'%');
        let mut next = if is_wildcard { reached.clone() } else { vec![false; reached.len()] };
        for (at, &octet) in name.iter().enumerate() {
            next[at + 1] |= match wanted {
                b'*' => next[at],
                b'%' => next[at] && octet != b'/',
                _ => reached[at] && octet.eq_ignore_ascii_case(&wanted),
            };
        }
        reached = next;
    }
    reached[name.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::station::testing::who;
    use urf_mail::message::testing::area;
    use userd_client::auth::Login;

    fn test_header(id: u32, from: &str, to: &str, subject: &str) -> message::Header {
        urf_mail::message::testing::header(
            id,
            message::Type::Personal,
            from,
            to,
            subject,
            jiff::Timestamp::constant(1_700_000_000, 0),
        )
    }
    fn test_message(from: &str, to: &str, subject: &str) -> message::New {
        urf_mail::message::testing::new_message(
            message::Type::Personal,
            from,
            to,
            subject,
            jiff::Timestamp::constant(1_700_000_000, 0),
        )
    }

    fn test_msg(id: u32) -> MailboxMessage {
        MailboxMessage {
            uid: NonZeroU32::new(id).unwrap(),
            header: test_header(id, "N7LEM", "W1AW", &format!("msg {id}")),
            deleted: false,
        }
    }

    fn read(mut msg: MailboxMessage) -> MailboxMessage {
        msg.header.read_at = Some(jiff::Timestamp::constant(1_700_000_001, 0));
        msg
    }

    #[test]
    fn a_sequence_number_is_its_position_from_one() {
        assert_eq!(seq(0), NonZeroU32::MIN);
        assert_eq!(seq(2).get(), 3);
    }

    #[test]
    fn the_next_uid_follows_the_last_message() {
        assert_eq!(uid_next(&[]), NonZeroU32::MIN);
        assert_eq!(uid_next(&[test_msg(10), test_msg(30)]).get(), 31);
    }

    #[test]
    fn the_first_unseen_message_is_named_by_sequence_number() {
        assert_eq!(first_unseen(&[]), None);
        assert_eq!(first_unseen(&[read(test_msg(10)), read(test_msg(20))]), None);
        let msgs = [read(test_msg(10)), read(test_msg(20)), test_msg(30), test_msg(40)];
        assert_eq!(first_unseen(&msgs).map(NonZeroU32::get), Some(3));
        assert_eq!(unseen(&msgs), 2);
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
        s.authenticate(who("N7LEM"), Login { sysop: false });
        assert!(s.is_authenticated());
        assert_eq!(s.operator().map(urf::station::Callsign::as_str), Some("N7LEM"));
    }

    #[test]
    fn select_sets_mailbox() {
        let mut s = Session::new();
        s.authenticate(who("N7LEM"), Login { sysop: false });
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20)]);
        assert!(s.is_selected());
        assert_eq!(s.messages(), [test_msg(10), test_msg(20)]);
    }

    // ── resolve_set ──────────────────────────────────────────

    #[test]
    fn resolve_set_seq_mode() {
        let mut s = Session::new();
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20), test_msg(30)]);
        let indices = s.resolve_set(&[(1, 2)], false);
        assert_eq!(indices, vec![0, 1]);
    }

    #[test]
    fn resolve_set_uid_mode() {
        let mut s = Session::new();
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20), test_msg(30)]);
        let indices = s.resolve_set(&[(20, 30)], true);
        assert_eq!(indices, vec![1, 2]);
    }

    #[test]
    fn resolve_set_reversed_range() {
        let mut s = Session::new();
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20)]);
        let indices = s.resolve_set(&[(2, 1)], false);
        assert_eq!(indices, vec![0, 1]);
    }

    #[test]
    fn resolve_set_empty_mailbox() {
        let s = Session::new();
        let indices = s.resolve_set(&[(1, 5)], false);
        assert_eq!(indices, Vec::<usize>::new());
    }

    #[test]
    fn resolve_set_no_duplicates() {
        let mut s = Session::new();
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20)]);
        // Overlapping ranges should not produce duplicate indices.
        let indices = s.resolve_set(&[(1, 2), (1, 1)], false);
        assert_eq!(indices, vec![0, 1]);
    }

    // ── max_value ────────────────────────────────────────────

    #[test]
    fn max_value_seq_mode() {
        let mut s = Session::new();
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20), test_msg(30)]);
        assert_eq!(s.max_value(false), 3);
    }

    #[test]
    fn max_value_uid_mode() {
        let mut s = Session::new();
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20), test_msg(30)]);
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
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20), test_msg(30)]);
        s.set_deleted_at(1, true); // msg 20

        assert_eq!(s.expunge(), vec![(NonZeroU32::new(2).unwrap(), message::Id(20))]);

        // Remaining messages should be renumbered.
        assert_eq!(s.messages(), [test_msg(10), test_msg(30)]);
    }

    #[test]
    fn expunge_no_deleted_is_noop() {
        let mut s = Session::new();
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20)]);
        assert_eq!(s.expunge(), Vec::<(NonZeroU32, message::Id)>::new());
        assert_eq!(s.messages(), [test_msg(10), test_msg(20)]);
    }

    #[test]
    fn expunge_all_deleted() {
        let mut s = Session::new();
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20)]);
        s.set_deleted_at(0, true);
        s.set_deleted_at(1, true);
        assert_eq!(
            s.expunge(),
            vec![(NonZeroU32::MIN, message::Id(10)), (NonZeroU32::MIN, message::Id(20))]
        );
        assert!(s.messages().is_empty());
    }

    // ── close ────────────────────────────────────────────────

    #[test]
    fn close_expunges_and_deselects() {
        let mut s = Session::new();
        s.authenticate(who("N7LEM"), Login { sysop: false });
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10), test_msg(20)]);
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
        s.select(area("/N7LEM"), Access::ReadWrite, vec![test_msg(10)]);
        s.set_deleted_at(99, true); // out of range
        assert!(!s.messages()[0].deleted);
    }

    // ── load_mailbox ─────────────────────────────────────────

    #[tokio::test]
    async fn load_inbox_returns_personal_messages() {
        let store = messagesd::test_util::served().client.messages;

        let hdr = test_message("W1AW", "N7LEM", "Hello");
        store.create_message(hdr, "body text").await.unwrap();

        let msgs = load_mailbox(&store, &who("N7LEM"), &area("/N7LEM")).await.unwrap();
        assert_eq!(
            msgs,
            [MailboxMessage {
                uid: NonZeroU32::MIN,
                header: message::Header {
                    body_length: 9,
                    ..test_header(1, "W1AW", "N7LEM", "Hello")
                },
                deleted: false,
            }]
        );
    }

    #[tokio::test]
    async fn a_uid_is_the_messages_number_in_its_mailbox() {
        let store = messagesd::test_util::served().client.messages;
        for to in ["K1ABC", "N7LEM", "K1ABC", "N7LEM", "N7LEM"] {
            store.create_message(test_message("W1AW", to, "Hello"), "body").await.unwrap();
        }
        store.kill_message(message::Id(4), Requester::Station).await.unwrap();
        let msgs = load_mailbox(&store, &who("N7LEM"), &area("/N7LEM")).await.unwrap();
        let uids: Vec<(u32, message::Id)> =
            msgs.iter().map(|msg| (msg.uid.get(), msg.header.id)).collect();
        assert_eq!(uids, [(1, message::Id(2)), (3, message::Id(5))]);
        assert_eq!(uid_next(&msgs).get(), 4);
    }

    #[tokio::test]
    async fn the_sent_mailbox_has_all_the_user_sent_seen_and_by_its_number_there() {
        let store = messagesd::test_util::served().client.messages;
        let mut bulletin = test_message("N7LEM", "WX", "Weather report");
        bulletin.msg_type = message::Type::Bulletin;
        let mut email = test_message("N7LEM", "", "To the Internet");
        email.dst = message::Destination::Email("a@b.example".parse().unwrap());
        for sent in [
            test_message("W1AW", "N7LEM", "Not sent by N7LEM"),
            test_message("N7LEM", "K1ABC", "Killed"),
            bulletin,
            test_message("W1AW", "K1ABC", "Not sent by N7LEM"),
            email,
            test_message("N7LEM", "N7LEM", "To oneself"),
        ] {
            store.create_message(sent, "body").await.unwrap();
        }
        store.kill_message(message::Id(2), Requester::Station).await.unwrap();
        let msgs = load_mailbox(&store, &who("N7LEM"), &area("/N7LEM/SENT")).await.unwrap();
        let uids: Vec<(u32, message::Id)> =
            msgs.iter().map(|msg| (msg.uid.get(), msg.header.id)).collect();
        assert_eq!(uids, [(2, message::Id(3)), (3, message::Id(5)), (4, message::Id(6))]);
        assert_eq!(uid_next(&msgs).get(), 5);
        assert_eq!(unseen(&msgs), 0);
        let inbox = load_mailbox(&store, &who("N7LEM"), &area("/N7LEM")).await.unwrap();
        let uids: Vec<(u32, message::Id)> =
            inbox.iter().map(|msg| (msg.uid.get(), msg.header.id)).collect();
        assert_eq!(uids, [(1, message::Id(1)), (2, message::Id(6))]);
        assert_eq!(unseen(&inbox), 2);
    }

    #[tokio::test]
    async fn load_mailbox_bulletin_category() {
        let store = messagesd::test_util::served().client.messages;

        let mut hdr = test_message("W1AW", "WX", "Weather report");
        hdr.msg_type = message::Type::Bulletin;
        store.create_message(hdr, "wx data").await.unwrap();

        let msgs = load_mailbox(&store, &who("N7LEM"), &area("/WX")).await.unwrap();
        assert_eq!(
            msgs,
            [MailboxMessage {
                uid: NonZeroU32::MIN,
                header: message::Header {
                    msg_type: message::Type::Bulletin,
                    body_length: 7,
                    ..test_header(1, "W1AW", "WX", "Weather report")
                },
                deleted: false,
            }]
        );
    }

    async fn store_with_bulletins_to(categories: &[&str]) -> messagesd_client::message::Handle {
        let store = messagesd::test_util::served().client.messages;
        for category in categories {
            let mut hdr = test_message("W1AW", category, "Bulletin");
            hdr.msg_type = message::Type::Bulletin;
            store.create_message(hdr, "text").await.unwrap();
        }
        store
    }

    fn uids(msgs: &[MailboxMessage]) -> Vec<(u32, message::Id)> {
        msgs.iter().map(|msg| (msg.uid.get(), msg.header.id)).collect()
    }

    #[tokio::test]
    async fn the_inbox_has_every_message_of_the_users_area_whatever_its_type_by_its_number() {
        let store = messagesd::test_util::served().client.messages;
        for (msg_type, to) in [
            (message::Type::Personal, "N7LEM"),
            (message::Type::Bulletin, "N7LEM"),
            (message::Type::Bulletin, "WX"),
            (message::Type::Traffic, "N7LEM"),
            (message::Type::Personal, "N7LEM"),
        ] {
            let mut new = test_message("W1AW", to, "Hello");
            new.msg_type = msg_type;
            store.create_message(new, "body").await.unwrap();
        }
        let inbox = load_mailbox(&store, &who("N7LEM"), &area("/N7LEM")).await.unwrap();
        assert_eq!(
            uids(&inbox),
            [(1, message::Id(1)), (2, message::Id(2)), (3, message::Id(4)), (4, message::Id(5))]
        );
    }

    #[tokio::test]
    async fn another_users_area_has_only_what_the_user_may_read() {
        let store = store_with_bulletins_to(&["K1ABC"]).await;
        store.create_message(test_message("W1AW", "K1ABC", "Private"), "body").await.unwrap();
        let msgs = load_mailbox(&store, &who("N7LEM"), &area("/K1ABC")).await.unwrap();
        assert_eq!(uids(&msgs), [(1, message::Id(1))]);
    }

    #[test]
    fn a_mailboxs_name_is_its_areas_path_with_inbox_for_the_users_own_area() {
        let name = |path| name_of(&area(path), &who("N7LEM"));
        assert_eq!(name("/N7LEM"), "INBOX");
        assert_eq!(name("/N7LEM/SENT"), "INBOX/SENT");
        assert_eq!(name("/WX"), "WX");
        assert_eq!(name("/WX/N7LEM"), "WX/N7LEM");
        assert_eq!(name("/K1ABC/SENT"), "K1ABC/SENT");
    }

    #[test]
    fn a_mailboxs_name_is_read_into_an_area_in_any_case() {
        let named = |name| area_named(name, &who("N7LEM"));
        assert_eq!(named("INBOX"), Some(area("/N7LEM")));
        assert_eq!(named("Inbox/Sent"), Some(area("/N7LEM/SENT")));
        assert_eq!(named("n7lem"), Some(area("/N7LEM")));
        assert_eq!(named("wx"), Some(area("/WX")));
        assert_eq!(named("WX/INBOX"), Some(area("/WX/INBOX")));
        for bad in ["", "/WX", "WX/", "INBOX/", "INBOX//SENT"] {
            assert_eq!(named(bad), None, "{bad:?}");
        }
    }

    #[tokio::test]
    async fn a_mailbox_is_found_by_the_name_of_its_area() {
        let store = store_with_bulletins_to(&["WX"]).await;
        for (name, path) in [
            ("inbox", "/N7LEM"),
            ("N7LEM", "/N7LEM"),
            ("Inbox/Sent", "/N7LEM/SENT"),
            ("N7LEM/SENT", "/N7LEM/SENT"),
            ("WX", "/WX"),
            ("wx", "/WX"),
        ] {
            let found = find_mailbox(&store, &who("N7LEM"), name).await.unwrap();
            assert_eq!(found, Some(area(path)), "{name}");
        }
    }

    #[tokio::test]
    async fn an_area_that_is_not_among_the_mailboxes_is_no_mailbox() {
        let store = store_with_bulletins_to(&["WX"]).await;
        store.create_message(test_message("W1AW", "K1ABC", "Private"), "body").await.unwrap();
        for name in ["", "Drafts", "SENT", "/WX", "WX/", "WX/NE", "K1ABC", "W1AW/SENT"] {
            let found = find_mailbox(&store, &who("N7LEM"), name).await.unwrap();
            assert_eq!(found, None, "{name:?}");
        }
    }

    async fn listed(store: &messagesd_client::message::Handle) -> Vec<String> {
        let mailboxes = list_mailboxes(store, &who("N7LEM")).await.unwrap();
        mailboxes.iter().map(ToString::to_string).collect()
    }

    #[tokio::test]
    async fn an_area_named_inbox_is_no_mailbox_because_inbox_names_the_users_own() {
        let store = store_with_bulletins_to(&["INBOX", "WX"]).await;
        assert_eq!(listed(&store).await, ["/N7LEM", "/N7LEM/SENT", "/WX"]);
    }

    #[tokio::test]
    async fn a_users_own_area_is_listed_once_when_it_has_bulletins_too() {
        let store = store_with_bulletins_to(&["K1ABC", "N7LEM"]).await;
        assert_eq!(listed(&store).await, ["/N7LEM", "/N7LEM/SENT", "/K1ABC"]);
    }

    #[test]
    fn a_percent_sign_stops_at_the_hierarchy_delimiter_and_an_asterisk_does_not() {
        assert!(matches("*", "INBOX/SENT"));
        assert!(matches("IN*T", "INBOX/SENT"));
        assert!(matches("%/%", "INBOX/SENT"));
        assert!(matches("INBOX/%", "INBOX/SENT"));
        assert!(matches("INBOX/SENT*", "INBOX/SENT"));
        assert!(matches("%", "INBOX"));
        assert!(matches("%", "WX"));
        assert!(!matches("%", "INBOX/SENT"));
        assert!(!matches("INBOX", "INBOX/SENT"));
    }

    #[test]
    fn a_pattern_matches_a_name_in_any_case() {
        assert!(matches("inbox", "INBOX"));
        assert!(matches("Inbox/Sent", "INBOX/SENT"));
        assert!(matches("w%", "WX"));
    }

    // ── list_mailboxes ───────────────────────────────────────

    #[tokio::test]
    async fn list_mailboxes_includes_the_users_areas_and_the_bulletin_areas() {
        let store = store_with_bulletins_to(&["WX", "DX"]).await;
        assert_eq!(listed(&store).await, ["/N7LEM", "/N7LEM/SENT", "/DX", "/WX"]);
    }

    #[tokio::test]
    async fn a_category_with_only_killed_bulletins_is_no_mailbox() {
        let store = store_with_bulletins_to(&["WX", "OLD"]).await;
        store.kill_message(message::Id(2), Requester::Station).await.unwrap();
        assert_eq!(listed(&store).await, ["/N7LEM", "/N7LEM/SENT", "/WX"]);
    }

    #[tokio::test]
    async fn list_mailboxes_empty_store() {
        let store = messagesd::test_util::served().client.messages;
        assert_eq!(listed(&store).await, ["/N7LEM", "/N7LEM/SENT"]);
    }
}
