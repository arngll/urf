// SPDX-License-Identifier: ISC

//! SQLite-backed message store using [`DbActor`] closure-dispatch.
//!
//! All mutable state (the [`rusqlite::Connection`]) lives on a dedicated
//! OS thread owned by the [`DbActor`].  Callers interact through [`Handle`],
//! which sends closures to the actor and returns their results and errors.

use std::path::Path;

use bytes::Bytes;
use jiff::{SignedDuration, Timestamp};
use rusqlite::types::{Null, Value};
use rusqlite::{Connection, OptionalExtension, Row, ToSql, Transaction, params, params_from_iter};

use crate::store::Error;
use crate::store::message::permission;
use crate::store::message::selection::{self, EMAIL_DST, ENTRIES};
use crate::store::schema::MESSAGE_SCHEMA;
use messagesd_client::Refusal;
use messagesd_client::message::{
    Category, Found, Reference, Requester, Scope, Sequence, SequenceMark, Traffic,
};
use urf::station;
use urf::store::actor::{DbActor, Reader};
use urf::store::error::StoreError;
use urf::store::error::corrupt;
use urf::store::{column_usize, param_usize, parse_db_timestamp};
use urf_mail::message;
use urf_mail::message::sequence;

const BIDS_RECORDED: i64 = 1;

// ---------------------------------------------------------------------------
// Handle — the public API
// ---------------------------------------------------------------------------

/// Channel-based handle to the message store actor thread.
///
/// All methods take `&self`; the [`DbActor`] sender is `Clone + Send + Sync`.
/// Dropping every clone of a `Handle` closes the channel and causes
/// the actor thread to exit.
#[derive(Clone)]
pub struct Handle {
    bbs: station::Id,
    db: DbActor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marking {
    Kill,
    Unkill,
    Hold,
    Release,
    Read(Timestamp),
    Unread,
    Deliver,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lifetimes {
    pub personal: Timestamp,
    pub traffic: Timestamp,
    pub bulletin: Timestamp,
    pub bulletin_from: Vec<(String, Timestamp)>,
    pub bulletin_to: Vec<(String, Timestamp)>,
    pub bulletin_at: Vec<(String, Timestamp)>,
}

impl Handle {
    /// Open (or create) a SQLite message store at `path` and spawn the
    /// actor thread that owns the connection.
    pub fn open(path: &Path, bbs: &station::Id) -> Result<Self, StoreError> {
        let db = DbActor::open(path, MESSAGE_SCHEMA, "msg-store")?;
        let handle = Self { db, bbs: *bbs };
        handle.add_routed_at()?;
        handle.drop_read()?;
        handle.give_every_message_a_bid()?;
        Ok(handle)
    }

    /// Add the `routed_at` column to a store written before routing was
    /// recorded, and mark every message already in it as considered.
    ///
    /// `CREATE TABLE IF NOT EXISTS` leaves an older table as it is, so the
    /// column has to be added here.  Messages older than the column were
    /// routed, or not, under the old rules.  They cannot be reconsidered
    /// now, because their partners may already have them, so they count as
    /// done.
    fn add_routed_at(&self) -> Result<(), StoreError> {
        self.db.write(|conn| {
            let present: bool = conn
                .prepare_cached(
                    "SELECT 1 FROM pragma_table_info('message_headers') WHERE name = 'routed_at'",
                )
                .and_then(|mut stmt| stmt.exists([]))?;
            if !present {
                conn.execute_batch(
                    "ALTER TABLE message_headers ADD COLUMN routed_at TEXT;\n\
                     UPDATE message_headers SET routed_at = created WHERE routed_at IS NULL;",
                )?;
            }
            // This runs whether or not the column was just added.  A
            // partial index that names the column cannot be in the schema
            // batch, which runs against a table that may predate it.
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS message_headers_unrouted \
                     ON message_headers (id) WHERE routed_at IS NULL;",
            )?;
            Ok(())
        })
    }

    fn give_every_message_a_bid(&self) -> Result<(), StoreError> {
        let bbs = self.bbs;
        self.db.write(move |tx| {
            do_give_missing_bids(tx, &bbs)?;
            let version: i64 =
                tx.prepare_cached("PRAGMA user_version")?.query_row([], |row| row.get(0))?;
            if version < BIDS_RECORDED {
                tx.prepare_cached(
                    "INSERT OR IGNORE INTO msg_bids (bid, created) \
                     SELECT bid, created FROM message_headers",
                )?
                .execute([])?;
                tx.execute_batch(&format!("PRAGMA user_version = {BIDS_RECORDED}"))?;
            }
            Ok(())
        })
    }

    fn drop_read(&self) -> Result<(), StoreError> {
        self.db.write(|conn| {
            let present: bool = conn
                .prepare_cached(
                    "SELECT 1 FROM pragma_table_info('message_headers') WHERE name = 'read'",
                )
                .and_then(|mut stmt| stmt.exists([]))?;
            if present {
                conn.execute_batch(
                    "UPDATE message_headers SET read_at = created WHERE read = 1 AND read_at IS NULL;\n\
                     ALTER TABLE message_headers DROP COLUMN read;",
                )?;
            }
            Ok(())
        })
    }

    // -- Routing -------------------------------------------------------------

    pub fn queued(&self) -> Result<std::collections::HashSet<message::Id>, StoreError> {
        self.db.read(|conn| {
            let mut stmt = conn.prepare_cached("SELECT DISTINCT msg_id FROM send_queue")?;
            let ids =
                stmt.query_map([], |row| row.get::<_, u32>(0))?.collect::<Result<Vec<u32>, _>>()?;
            Ok(ids.into_iter().map(message::Id).collect())
        })
    }

    pub fn unroute_unsent(&self) -> Result<Vec<message::Id>, StoreError> {
        self.db.write(|tx| {
            let ids = {
                let mut stmt = tx.prepare_cached(
                    "SELECT id FROM message_headers WHERE routed_at IS NOT NULL \
                     AND forwarded_at IS NULL AND killed = 0 AND delivered = 0 ORDER BY id",
                )?;
                stmt.query_map([], |row| row.get::<_, u32>(0))?.collect::<Result<Vec<u32>, _>>()?
            };
            for &id in &ids {
                tx.prepare_cached("DELETE FROM send_queue WHERE msg_id = ?1")?
                    .execute(params![i64::from(id)])?;
                tx.prepare_cached("UPDATE message_headers SET routed_at = NULL WHERE id = ?1")?
                    .execute(params![i64::from(id)])?;
            }
            Ok(ids.into_iter().map(message::Id).collect())
        })
    }

    /// Messages the forward task has not yet considered, oldest first.
    pub fn unrouted(&self) -> Result<Vec<message::Id>, StoreError> {
        self.db.read(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT id FROM message_headers WHERE routed_at IS NULL ORDER BY id",
            )?;
            let ids =
                stmt.query_map([], |row| row.get::<_, u32>(0))?.collect::<Result<Vec<u32>, _>>()?;
            Ok(ids.into_iter().map(message::Id).collect())
        })
    }

    /// Queue a message for each remote and record that it was
    /// considered, in one transaction.
    ///
    /// A message queued but not marked would be queued again on the next
    /// scan, and one marked but not queued would never be sent.
    pub fn enqueue_and_mark_routed(
        &self,
        msg_id: message::Id,
        remotes: Vec<station::Id>,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.db.write(move |tx| {
            do_enqueue_for_remotes(tx, msg_id, &remotes, now)?;
            tx.prepare_cached("UPDATE message_headers SET routed_at = ?1 WHERE id = ?2")?
                .execute(params![urf::store::db_timestamp(now), i64::from(msg_id.0)])?;
            Ok::<(), StoreError>(())
        })
    }

    /// Run periodic maintenance (purge killed messages, expire old BIDs)
    /// in one transaction.
    ///
    /// Returns the purged messages and the number of expired BIDs.
    pub fn run_housekeeping(
        &self,
        bid_max_age: SignedDuration,
        now: Timestamp,
    ) -> Result<(Vec<message::Id>, usize), StoreError> {
        self.db.write(move |conn| do_run_housekeeping(conn, bid_max_age, now))
    }

    // -- Write ---------------------------------------------------------------

    /// Create a new message with the given message and body.
    ///
    /// The store assigns a [`message::Id`] and returns it.
    pub fn create_message(
        &self,
        new: message::New,
        body: impl AsRef<[u8]>,
    ) -> Result<message::Id, Error> {
        let body = body.as_ref().to_vec();
        let bbs = self.bbs;
        self.db.write(move |conn| do_create_message(conn, &bbs, &new, &body, &[]))
    }

    pub fn create_messages(
        &self,
        messages: Vec<(message::New, String)>,
    ) -> Result<Vec<message::Id>, Error> {
        let bbs = self.bbs;
        self.db.write(move |tx| do_create_messages(tx, &bbs, &messages))
    }

    /// Create a new message with attachments.
    pub fn create_message_with_attachments(
        &self,
        new: message::New,
        body: impl AsRef<[u8]>,
        attachment_data: &[Vec<u8>],
    ) -> Result<message::Id, Error> {
        let body = body.as_ref().to_vec();
        let bbs = self.bbs;
        let attachment_data = attachment_data.to_vec();
        self.db.write(move |conn| do_create_message(conn, &bbs, &new, &body, &attachment_data))
    }

    pub fn mark(
        &self,
        which: &Reference,
        marking: Marking,
        requester: Requester,
    ) -> Result<(), Error> {
        let which = which.clone();
        self.db.write(move |tx| {
            let header = found(&Reader::of(tx), &which, &requester)?;
            permission::allow(&requester, &marking, &header)?;
            Ok(do_mark(tx, header.id, marking)?)
        })
    }

    pub fn mark_shown(
        &self,
        name: &message::Name,
        at: Timestamp,
        requester: Requester,
    ) -> Result<(), Error> {
        let which = Reference::Name(name.clone());
        let marking = Marking::Read(at);
        let scope = Scope { requester, killed: false };
        let shown = message::Selection::Numbered(vec![name.clone().into()]);
        let seen = selection::mark(&sequence::Name::seen(), &shown, SequenceMark::Add, &scope, at);
        self.db.write(move |tx| {
            let header = found(&Reader::of(tx), &which, &requester)?;
            if permission::allow(&requester, &marking, &header).is_ok() {
                do_mark(tx, header.id, marking)?;
            }
            do_mark_sequence(tx, seen)?;
            Ok::<(), Error>(())
        })
    }

    pub fn mark_sent(&self, id: message::Id, sender: &station::Callsign) -> Result<(), StoreError> {
        let sender = *sender;
        self.db.write(move |tx| {
            tx.prepare_cached(
                "INSERT OR IGNORE INTO sequences (operator, name, area, msg_id) \
                 SELECT ?1, ?2, area, msg_id FROM places \
                 JOIN message_headers ON id = msg_id \
                 WHERE msg_id = ?3 AND from_call = ?1 COLLATE NOCASE AND killed = 0 \
                 AND area <> ?4",
            )?
            .execute(params![
                sender.as_str(),
                sequence::Name::seen().as_str(),
                i64::from(id.0),
                message::Area::of_user(&sender).to_string(),
            ])?;
            Ok(())
        })
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn set_times(
        &self,
        id: message::Id,
        read_at: Option<Timestamp>,
        forwarded_at: Option<Timestamp>,
    ) -> Result<(), StoreError> {
        self.db.write(move |tx| {
            tx.prepare_cached(
                "UPDATE message_headers SET read_at = ?1, forwarded_at = ?2 WHERE id = ?3",
            )?
            .execute(params![
                read_at.map(urf::store::db_timestamp),
                forwarded_at.map(urf::store::db_timestamp),
                i64::from(id.0)
            ])?;
            Ok(())
        })
    }

    /// Kill multiple messages by ID.
    pub fn kill_by_ids(&self, ids: &[message::Id], requester: Requester) -> Result<(), Error> {
        let ids = ids.to_vec();
        self.db.write(move |tx| do_kill_by_ids(tx, &ids, &requester))
    }

    pub fn kill_and_report(
        &self,
        ids: Vec<message::Id>,
        reports: Vec<(message::New, String)>,
    ) -> Result<(), Error> {
        let bbs = self.bbs;
        self.db.write(move |tx| {
            do_kill_by_ids(tx, &ids, &Requester::Station)?;
            do_create_messages(tx, &bbs, &reports)?;
            Ok(())
        })
    }

    /// Override the next message ID counter.
    ///
    /// Rejects values that would collide with existing IDs.
    pub fn set_next_id(&self, id: message::Id) -> Result<(), Error> {
        self.db.write(move |conn| do_set_next_id(conn, id))
    }

    // -- Read ----------------------------------------------------------------

    /// Retrieve a single message header by ID.
    pub fn get_header(&self, id: message::Id) -> Result<Option<message::Header>, StoreError> {
        self.db.read(move |conn| do_get_header(conn, id))
    }

    pub fn header_for(
        &self,
        which: &Reference,
        requester: Requester,
    ) -> Result<message::Header, Error> {
        let which = which.clone();
        self.db.read(move |conn| conn.snapshot(|conn| readable(conn, &which, &requester)))
    }

    pub fn body_for(&self, which: &Reference, requester: Requester) -> Result<Bytes, Error> {
        let which = which.clone();
        self.db.read(move |conn| {
            conn.snapshot(|conn| {
                let header = readable(conn, &which, &requester)?;
                do_read_body(conn, header.id)
            })
        })
    }

    pub fn attachment_for(
        &self,
        which: &Reference,
        index: usize,
        requester: Requester,
    ) -> Result<Vec<u8>, Error> {
        let which = which.clone();
        self.db.read(move |conn| {
            conn.snapshot(|conn| {
                let header = readable(conn, &which, &requester)?;
                do_read_attachment(conn, header.id, index)
            })
        })
    }

    pub fn numbered(
        &self,
        numbers: &message::Numbered,
        requester: Requester,
    ) -> Result<Vec<message::Name>, StoreError> {
        if !permission::may_open(&requester, &numbers.area) {
            return Ok(Vec::new());
        }
        let message::Numbered { area, spans } = numbers.clone();
        self.db.read(move |conn| do_numbered(conn, &area, &spans))
    }

    pub fn places(&self, id: message::Id) -> Result<Vec<message::Name>, StoreError> {
        self.db.read(move |conn| do_places(conn, id))
    }

    /// Read the body of a message.
    pub fn read_body(&self, id: message::Id) -> Result<Bytes, Error> {
        self.db.read(move |conn| do_read_body(conn, id))
    }

    /// List personal messages for a user, starting after `since_id`, up to `limit`.
    pub fn list_for_user(
        &self,
        operator: &station::Callsign,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Entry>, StoreError> {
        let call = operator.to_string();
        let personal = message::Type::Personal;
        self.db.read(move |conn| do_list_addressed(conn, &call, personal, since_id, limit))
    }

    /// List bulletins in a category, starting after `since_id`, up to `limit`.
    pub fn list_bulletins(
        &self,
        category: &str,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Entry>, StoreError> {
        let category = category.to_string();
        let bulletin = message::Type::Bulletin;
        self.db.read(move |conn| do_list_addressed(conn, &category, bulletin, since_id, limit))
    }

    pub fn list_sent(
        &self,
        sender: &station::Callsign,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Entry>, StoreError> {
        let area = message::Area::sent_by(sender).to_string();
        self.db.read(move |conn| do_list_sent(conn, &area, since_id, limit))
    }

    /// List all messages starting after `since_id`, up to `limit`.
    #[cfg(test)]
    pub fn list_all(
        &self,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError> {
        self.db.read(move |conn| do_list_all(conn, since_id, limit))
    }

    /// Count unread personal messages for a user.
    pub fn count_new_for(&self, call: &station::Callsign) -> Result<usize, StoreError> {
        let call = call.to_string();
        self.db.read(move |conn| Ok(do_count_new_for(conn, &call)?))
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn forget_bids_for_tests(&self) -> Result<(), StoreError> {
        self.db.write(|conn| {
            conn.execute_batch("DROP TABLE msg_bids")?;
            Ok(())
        })
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn drop_body_for_tests(&self, id: message::Id) -> Result<(), StoreError> {
        self.db.write(move |conn| {
            conn.prepare_cached("DELETE FROM message_bodies WHERE msg_id = ?1")?
                .execute(params![i64::from(id.0)])?;
            Ok(())
        })
    }

    /// Check whether a BID already exists.
    pub fn has_bid(&self, bid: &message::Bid) -> Result<bool, StoreError> {
        let bid = bid.to_string();
        self.db.read(move |conn| Ok(do_has_bid(conn, &bid)?))
    }

    /// Return the total number of live (non-killed) messages.
    #[cfg(test)]
    pub fn message_count(&self) -> Result<usize, StoreError> {
        self.db.read(|conn| Ok(do_message_count(conn)?))
    }

    pub fn bulletins_since(&self, id: message::Id) -> Result<Vec<message::Header>, StoreError> {
        self.db.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT * FROM message_headers \
                 WHERE id > ?1 AND msg_type = 'B' AND killed = 0 AND held = 0 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![i64::from(id.0)], row_to_header)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    pub fn who_has_unread(&self) -> Result<Vec<message::Recipient>, StoreError> {
        self.db.read(|conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT DISTINCT to_call FROM message_headers \
                 WHERE msg_type = 'P' AND read_at IS NULL AND killed = 0 AND held = 0 ORDER BY to_call",
            )?;
            let rows =
                stmt.query_map([], |row| row.get::<_, String>(0).map(message::Recipient::from))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// Return all message headers (owned).
    pub fn all_headers(&self) -> Result<Vec<message::Header>, StoreError> {
        self.db.read(do_all_headers)
    }

    pub fn select(
        &self,
        which: &message::Selection,
        scope: &Scope,
        now: Timestamp,
    ) -> Result<Vec<message::Entry>, StoreError> {
        let query = selection::select(which, scope, now);
        self.db.read(move |conn| entries(conn, &query.sql, query.params))
    }

    pub fn mark_sequence(
        &self,
        name: &sequence::Name,
        which: &message::Selection,
        mark: SequenceMark,
        scope: &Scope,
        now: Timestamp,
    ) -> Result<usize, StoreError> {
        let mark = selection::mark(name, which, mark, scope, now);
        self.db.write(move |tx| do_mark_sequence(tx, mark))
    }

    pub fn sequences(&self, operator: &station::Callsign) -> Result<Vec<Sequence>, StoreError> {
        let operator = *operator;
        self.db.read(move |conn| do_sequences(conn, &operator))
    }

    pub fn categories(
        &self,
        operator: Option<&station::Callsign>,
    ) -> Result<Vec<Category>, StoreError> {
        let operator = operator.copied();
        self.db.read(move |conn| do_categories(conn, operator.as_ref()))
    }

    pub fn traffic(&self) -> Result<Traffic, StoreError> {
        self.db.read(do_traffic)
    }

    pub fn expired(&self, lifetimes: &Lifetimes) -> Result<Vec<message::Entry>, StoreError> {
        let (sql, params) = expired_query(lifetimes);
        self.db.read(move |conn| entries(conn, &sql, params))
    }

    pub fn bulletins_created_since(
        &self,
        since: Timestamp,
    ) -> Result<Vec<message::Header>, StoreError> {
        let sql = format!(
            "SELECT * FROM message_headers WHERE msg_type = 'B' AND killed = 0 \
             AND NOT {EMAIL_DST} AND created >= ? ORDER BY id ASC"
        );
        let since = Value::Text(urf::store::db_timestamp(since));
        self.db.read(move |conn| headers(conn, &sql, vec![since]))
    }

    pub fn search(&self, text: &str, skip: usize, take: usize) -> Result<Found, StoreError> {
        let text = text.to_ascii_uppercase();
        self.db.read(move |conn| do_search(conn, &text, skip, take))
    }

    pub fn unforwarded_email(
        &self,
        relay: Option<&message::At>,
    ) -> Result<Vec<message::Id>, StoreError> {
        let relay = relay.map_or(Value::Null, |at| Value::Text(at.to_string()));
        self.db.read(move |conn| do_unforwarded_email(conn, relay))
    }

    /// Return the next message ID that will be assigned.
    pub fn next_id(&self) -> Result<message::Id, StoreError> {
        self.db.read(do_next_id)
    }

    // -- Send queue ----------------------------------------------------------

    /// Add a message to the send queue for the given remotes.
    pub fn enqueue_for_remotes(
        &self,
        msg_id: message::Id,
        remotes: Vec<station::Id>,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.db.write(move |conn| do_enqueue_for_remotes(conn, msg_id, &remotes, now))
    }

    /// Confirm successful delivery of a message to a remote.
    ///
    /// Deletes the queue entry.  If no queue entries remain for this message,
    /// atomically sets `forwarded_at` (unless killed or delivered).
    pub fn confirm_sent(
        &self,
        msg_id: message::Id,
        remote: &station::Id,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let remote = *remote;
        self.db.write(move |conn| do_confirm_sent(conn, msg_id, &remote, now))
    }

    /// Return message IDs pending delivery for a remote.
    ///
    /// Excludes killed, held, and delivered messages.
    pub fn pending_for_remote(&self, remote: &station::Id) -> Result<Vec<message::Id>, StoreError> {
        let remote = *remote;
        self.db.read(move |conn| do_pending_for_remote(conn, &remote))
    }
}

#[cfg(any(test, feature = "test-util"))]
impl Handle {
    fn mark_by_id(&self, id: message::Id, marking: Marking) -> Result<(), Error> {
        self.mark(&id.into(), marking, Requester::Station)
    }

    /// Mark a message as killed.
    pub fn kill_message(&self, id: message::Id) -> Result<(), Error> {
        self.mark_by_id(id, Marking::Kill)
    }

    /// Reverse a kill, restoring the message to its prior state.
    pub fn unkill_message(&self, id: message::Id) -> Result<(), Error> {
        self.mark_by_id(id, Marking::Unkill)
    }

    /// Place a message on hold (sysop action).
    pub fn hold_message(&self, id: message::Id) -> Result<(), Error> {
        self.mark_by_id(id, Marking::Hold)
    }

    /// Release a held message.
    pub fn unhold_message(&self, id: message::Id) -> Result<(), Error> {
        self.mark_by_id(id, Marking::Release)
    }

    /// Mark a message as read by its recipient.
    pub fn mark_read(&self, id: message::Id, now: Timestamp) -> Result<(), Error> {
        self.mark_by_id(id, Marking::Read(now))
    }

    pub fn mark_unread(&self, id: message::Id) -> Result<(), Error> {
        self.mark_by_id(id, Marking::Unread)
    }

    /// Mark a message as delivered (NTS confirmed delivery).
    pub fn mark_delivered(&self, id: message::Id) -> Result<(), Error> {
        self.mark_by_id(id, Marking::Deliver)
    }

    pub fn get_named(&self, name: &message::Name) -> Result<Option<message::Header>, StoreError> {
        let area = name.area.to_string();
        let number = name.number.get();
        self.db.read(move |conn| do_get_named(conn, &area, number))
    }

    /// Read raw attachment data.
    pub fn read_attachment(&self, msg_id: message::Id, index: usize) -> Result<Vec<u8>, Error> {
        self.db.read(move |conn| do_read_attachment(conn, msg_id, index))
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

/// Map a rusqlite row to a [`message::Header`].
///
/// Attachment metadata is _not_ loaded here; callers must populate it
/// separately via [`load_attachments`].
fn row_to_header(row: &rusqlite::Row<'_>) -> rusqlite::Result<message::Header> {
    let id: u32 = row.get("id")?;
    let msg_type_str: String = row.get("msg_type")?;
    let body_length = column_usize(row.get("body_length")?)?;
    let created_str: String = row.get("created")?;
    let read_at_str: Option<String> = row.get("read_at")?;
    let forwarded_at_str: Option<String> = row.get("forwarded_at")?;
    let killed: bool = row.get("killed")?;
    let held: bool = row.get("held")?;
    let delivered: bool = row.get("delivered")?;

    let msg_type =
        msg_type_str.chars().next().and_then(message::Type::from_char).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                format!("invalid message type: {msg_type_str:?}").into(),
            )
        })?;

    let bid_str: String = row.get("bid")?;
    let bid =
        message::Bid::new(&bid_str).ok_or_else(|| corrupt(format!("message {id} has no BID")))?;

    Ok(message::Header {
        id: message::Id(id),
        msg_type,
        from: row.get::<_, String>("from_call")?.into(),
        dst: message::Columns { to: row.get("to_call")?, at: row.get("at_bbs")? }.into(),
        bid,
        subject: row.get("subject")?,
        body_length,
        created: parse_db_timestamp(&created_str)?,
        read_at: read_at_str.as_deref().map(parse_db_timestamp).transpose()?,
        forwarded_at: forwarded_at_str.as_deref().map(parse_db_timestamp).transpose()?,
        attachments: Vec::new(),
        killed,
        held,
        delivered,
    })
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<message::Entry> {
    Ok(message::Entry { name: row_to_name(row)?, header: row_to_header(row)? })
}

fn row_to_name(row: &rusqlite::Row<'_>) -> rusqlite::Result<message::Name> {
    Ok(message::Name {
        area: area(&row.get::<_, String>("area")?)?,
        number: number(row.get("number")?)?,
    })
}

fn area(path: &str) -> rusqlite::Result<message::Area> {
    path.parse().map_err(|e: message::NotAnArea| corrupt(e.to_string()))
}

fn number(number: u32) -> rusqlite::Result<message::Number> {
    message::Number::new(number).ok_or_else(|| corrupt("a message has the number 0".to_owned()))
}

fn load_attachments(
    conn: &Reader<'_>,
    msg_id: message::Id,
) -> Result<Vec<message::Attachment>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT name, content_type, size FROM attachments \
             WHERE msg_id = ?1 ORDER BY idx",
    )?;

    let rows = stmt.query_map(params![i64::from(msg_id.0)], |row| {
        Ok(message::Attachment {
            name: row.get(0)?,
            content_type: row.get(1)?,
            size: column_usize(row.get(2)?)?,
        })
    })?;

    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn do_next_id(conn: &Reader<'_>) -> Result<message::Id, StoreError> {
    // Check the meta table first.
    let from_meta: Option<String> = conn
        .prepare_cached("SELECT value FROM meta WHERE key = 'next_id'")?
        .query_row([], |row| row.get(0))
        .optional()?;

    if let Some(val) = from_meta
        && let Ok(n) = val.parse::<u32>()
    {
        return Ok(message::Id(n));
    }

    // Fall back to max(id) + 1.
    let max_id = highest_id(conn)?;

    let next = max_id.checked_add(1).ok_or_else(|| corrupt("no message id is left".to_owned()))?;
    Ok(message::Id(next))
}

fn highest_id(conn: &Reader<'_>) -> Result<u32, StoreError> {
    Ok(conn
        .prepare_cached("SELECT COALESCE(MAX(id), 0) FROM message_headers")?
        .query_row([], |row| row.get(0))?)
}

// -- Transactional write operations -----------------------------------------

fn do_give_missing_bids(tx: &Transaction<'_>, bbs: &station::Id) -> rusqlite::Result<()> {
    let without: Vec<u32> = tx
        .prepare_cached(
            "SELECT id FROM message_headers \
             WHERE bid = '' OR bid IS NULL OR length(CAST(bid AS BLOB)) > ?1",
        )?
        .query_map(params![param_usize(message::Bid::MAX_LEN)], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in without {
        let bid = message::Bid::assigned(message::Id(id), bbs);
        tx.prepare_cached("UPDATE message_headers SET bid = ?1 WHERE id = ?2")?
            .execute(params![bid.as_str(), id])?;
        tx.prepare_cached(
            "INSERT OR IGNORE INTO msg_bids (bid, created) \
             SELECT bid, created FROM message_headers WHERE id = ?1",
        )?
        .execute(params![id])?;
    }
    Ok(())
}

fn next_number(tx: &Transaction<'_>, area: &str) -> Result<message::Number, StoreError> {
    let given = tx
        .prepare_cached(
            "INSERT INTO areas (name, next_number) VALUES (?1, 2) \
             ON CONFLICT (name) DO UPDATE SET next_number = next_number + 1 \
             RETURNING next_number - 1",
        )?
        .query_row(params![area], |row| row.get(0).and_then(number))?;
    Ok(given)
}

fn do_create_message(
    tx: &Transaction<'_>,
    bbs: &station::Id,
    new: &message::New,
    body: &[u8],
    attachment_data: &[Vec<u8>],
) -> Result<message::Id, Error> {
    let next = do_next_id(&Reader::of(tx))?;
    let (id, bid) = match &new.bid {
        Some(bid) => (next, bid.clone()),
        None => first_unused_bid(&Reader::of(tx), next, bbs)?,
    };
    record_bid(tx, &bid, new.created)?;
    insert_message(tx, id, &bid, new, body, attachment_data)?;
    Ok(id)
}

fn do_create_messages(
    tx: &Transaction<'_>,
    bbs: &station::Id,
    messages: &[(message::New, String)],
) -> Result<Vec<message::Id>, Error> {
    messages
        .iter()
        .map(|(new, text)| do_create_message(tx, bbs, new, text.as_bytes(), &[]))
        .collect()
}

fn first_unused_bid(
    conn: &Reader<'_>,
    next: message::Id,
    bbs: &station::Id,
) -> Result<(message::Id, message::Bid), StoreError> {
    for id in (next.0..=u32::MAX).map(message::Id) {
        let bid = message::Bid::assigned(id, bbs);
        if !do_has_bid(conn, &bid)? {
            return Ok((id, bid));
        }
    }
    Err(corrupt("no message id is left".to_owned()).into())
}

fn record_bid(tx: &Transaction<'_>, bid: &message::Bid, created: Timestamp) -> Result<(), Error> {
    tx.prepare_cached("INSERT INTO msg_bids (bid, created) VALUES (?1, ?2)")
        .and_then(|mut stmt| stmt.execute(params![bid.as_str(), urf::store::db_timestamp(created)]))
        .map(drop)
        .map_err(|e| match e {
            rusqlite::Error::SqliteFailure(f, _)
                if f.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Refusal::DuplicateBid(bid.clone()).into()
            }
            e => StoreError::Database(e).into(),
        })
}

fn insert_message(
    tx: &Transaction<'_>,
    id: message::Id,
    bid: &message::Bid,
    new: &message::New,
    body: &[u8],
    attachment_data: &[Vec<u8>],
) -> Result<(), StoreError> {
    let id_val = i64::from(id.0);
    let msg_type = new.msg_type.as_char().to_string();
    let from = new.from.to_string();
    let dst = new.dst.columns();

    tx.prepare_cached(
        "INSERT INTO message_headers \
         (id, msg_type, from_call, to_call, at_bbs, bid, subject, \
          body_length, created, held) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?
    .execute(params![
        id_val,
        msg_type,
        from,
        dst.to,
        dst.at,
        bid.as_str(),
        new.subject,
        param_usize(body.len()),
        urf::store::db_timestamp(new.created),
        new.held,
    ])?;
    for area in message::areas_of(&from.as_str().into(), &dst.clone().into()) {
        let area = area.to_string();
        let number = next_number(tx, &area)?;
        tx.prepare_cached("INSERT INTO places (area, number, msg_id) VALUES (?1, ?2, ?3)")?
            .execute(params![area, number.get(), id_val])?;
    }

    tx.prepare_cached("INSERT INTO message_bodies (msg_id, body) VALUES (?1, ?2)")?
        .execute(params![id_val, body])?;

    for (idx, data) in attachment_data.iter().enumerate() {
        let att = new.attachments.get(idx).cloned().unwrap_or_else(|| message::Attachment {
            name: format!("attachment_{idx}"),
            content_type: "application/octet-stream".to_string(),
            size: data.len(),
        });
        tx.prepare_cached(
            "INSERT INTO attachments (msg_id, idx, name, content_type, size) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![
            id_val,
            param_usize(idx),
            att.name,
            att.content_type,
            param_usize(att.size)
        ])?;

        tx.prepare_cached("INSERT INTO attachment_data (msg_id, idx, data) VALUES (?1, ?2, ?3)")?
            .execute(params![id_val, param_usize(idx), data.as_slice()])?;
    }

    // Advance next_id.
    keep_next_id(tx, u64::from(id.0) + 1)
}

fn do_mark(tx: &Transaction<'_>, id: message::Id, marking: Marking) -> Result<(), StoreError> {
    match marking {
        Marking::Kill => set(tx, id, "killed", true)?,
        Marking::Unkill => set(tx, id, "killed", false)?,
        Marking::Hold => set(tx, id, "held", true)?,
        Marking::Release => set(tx, id, "held", false)?,
        Marking::Read(at) => set(tx, id, "read_at", urf::store::db_timestamp(at))?,
        Marking::Unread => set(tx, id, "read_at", Null)?,
        Marking::Deliver => {
            tx.prepare_cached(
                "UPDATE message_headers SET delivered = 1 WHERE id = ?1 AND killed = 0",
            )?
            .execute(params![i64::from(id.0)])?;
        }
    }
    Ok(())
}

fn set(
    tx: &Transaction<'_>,
    id: message::Id,
    column: &str,
    value: impl ToSql,
) -> rusqlite::Result<()> {
    tx.prepare_cached(&format!("UPDATE message_headers SET {column} = ?1 WHERE id = ?2"))?
        .execute(params![value, i64::from(id.0)])
        .map(drop)
}

fn do_mark_sequence(tx: &Transaction<'_>, marked: selection::Filter) -> Result<usize, StoreError> {
    Ok(tx.prepare_cached(&marked.sql)?.execute(params_from_iter(marked.params))?)
}

fn do_kill_by_ids(
    tx: &Transaction<'_>,
    ids: &[message::Id],
    requester: &Requester,
) -> Result<(), Error> {
    for &id in ids {
        let Some(header) = do_get_header(&Reader::of(tx), id)? else { continue };
        permission::allow(requester, &Marking::Kill, &header)?;
        do_mark(tx, id, Marking::Kill)?;
    }
    Ok(())
}

fn purge_killed_within(tx: &Transaction<'_>) -> Result<Vec<message::Id>, StoreError> {
    let ids: Vec<message::Id> = {
        let mut stmt =
            tx.prepare_cached("SELECT id FROM message_headers WHERE killed = 1 ORDER BY id")?;
        stmt.query_map([], |row| Ok(message::Id(row.get(0)?)))?.collect::<Result<Vec<_>, _>>()?
    };

    for &id in &ids {
        let id_val = i64::from(id.0);
        tx.prepare_cached("DELETE FROM send_queue WHERE msg_id = ?1")?.execute(params![id_val])?;
        tx.prepare_cached("DELETE FROM sequences WHERE msg_id = ?1")?.execute(params![id_val])?;
        tx.prepare_cached("DELETE FROM places WHERE msg_id = ?1")?.execute(params![id_val])?;
        tx.prepare_cached("DELETE FROM attachment_data WHERE msg_id = ?1")?
            .execute(params![id_val])?;
        tx.prepare_cached("DELETE FROM attachments WHERE msg_id = ?1")?.execute(params![id_val])?;
        tx.prepare_cached("DELETE FROM message_bodies WHERE msg_id = ?1")?
            .execute(params![id_val])?;
        tx.prepare_cached("DELETE FROM message_headers WHERE id = ?1")?.execute(params![id_val])?;
    }
    Ok(ids)
}

fn do_expire_bids(
    conn: &Transaction<'_>,
    max_age: SignedDuration,
    now: Timestamp,
) -> Result<usize, StoreError> {
    let Ok(cutoff) = now.checked_sub(max_age) else { return Ok(0) };
    let expired = bids_created_before(conn, cutoff)?;
    delete_bids(conn, &expired)
}

fn bids_created_before(conn: &Connection, cutoff: Timestamp) -> Result<Vec<String>, StoreError> {
    Ok(bids_created(conn)?
        .into_iter()
        .filter(|(_, created)| *created < cutoff)
        .map(|(bid, _)| bid)
        .collect())
}

fn delete_bids(conn: &Transaction<'_>, bids: &[String]) -> Result<usize, StoreError> {
    for bid in bids {
        conn.prepare_cached("DELETE FROM msg_bids WHERE bid = ?1")?.execute(params![bid])?;
    }
    Ok(bids.len())
}

fn bids_created(conn: &Connection) -> rusqlite::Result<Vec<(String, Timestamp)>> {
    let mut stmt = conn.prepare_cached("SELECT bid, created FROM msg_bids")?;
    let rows = stmt.query_map([], |row| {
        let created: String = row.get(1)?;
        Ok((row.get::<_, String>(0)?, parse_db_timestamp(&created)?))
    })?;
    rows.collect()
}

fn do_run_housekeeping(
    tx: &Transaction<'_>,
    bid_max_age: SignedDuration,
    now: Timestamp,
) -> Result<(Vec<message::Id>, usize), StoreError> {
    let purged = purge_killed_within(tx)?;
    let expired = do_expire_bids(tx, bid_max_age, now)?;
    Ok((purged, expired))
}

fn do_set_next_id(conn: &Transaction<'_>, id: message::Id) -> Result<(), Error> {
    // Reject if the requested ID would collide with existing messages.
    let max_id = highest_id(&Reader::of(conn))?;

    if id.0 <= max_id {
        return Err(Refusal::NextIdTaken { wanted: id, max: message::Id(max_id) }.into());
    }

    Ok(keep_next_id(conn, u64::from(id.0))?)
}

fn keep_next_id(tx: &Transaction<'_>, next: u64) -> Result<(), StoreError> {
    tx.prepare_cached("INSERT OR REPLACE INTO meta (key, value) VALUES ('next_id', ?1)")?
        .execute(params![next.to_string()])?;
    Ok(())
}

// -- Read operations --------------------------------------------------------

fn do_get_header(
    conn: &Reader<'_>,
    id: message::Id,
) -> Result<Option<message::Header>, StoreError> {
    let row = conn
        .prepare_cached("SELECT * FROM message_headers WHERE id = ?1")?
        .query_row(params![i64::from(id.0)], row_to_header)
        .optional()?;
    row.map(|header| with_attachments(conn, header)).transpose()
}

fn found(
    conn: &Reader<'_>,
    which: &Reference,
    requester: &Requester,
) -> Result<message::Header, Error> {
    match which {
        Reference::Id(id) => Ok(do_get_header(conn, *id)?.ok_or(Refusal::NotFound(*id))?),
        Reference::Name(name) => {
            let header = if permission::may_open(requester, &name.area) {
                do_get_named(conn, &name.area.to_string(), name.number.get())?
            } else {
                None
            };
            Ok(header.ok_or_else(|| Refusal::NoneAt(name.clone()))?)
        }
    }
}

fn readable(
    conn: &Reader<'_>,
    which: &Reference,
    requester: &Requester,
) -> Result<message::Header, Error> {
    let header = found(conn, which, requester)?;
    if !permission::may_read(requester, &header) {
        return Err(Refusal::NotYours(header.id).into());
    }
    Ok(header)
}

fn do_numbered(
    conn: &Reader<'_>,
    area: &message::Area,
    spans: &[message::Span],
) -> Result<Vec<message::Name>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT number FROM places WHERE area = ?1 AND number BETWEEN ?2 AND ?3 ORDER BY number",
    )?;
    let mut numbers = std::collections::BTreeSet::new();
    for span in spans {
        let within = params![area.to_string(), span.first().get(), span.last().get()];
        for found in stmt.query_map(within, |row| row.get("number").and_then(number))? {
            numbers.insert(found?);
        }
    }
    Ok(numbers.into_iter().map(|number| message::Name { area: area.clone(), number }).collect())
}

fn do_get_named(
    conn: &Reader<'_>,
    area: &str,
    number: u32,
) -> Result<Option<message::Header>, StoreError> {
    let row = conn
        .prepare_cached(
            "SELECT message_headers.* FROM places JOIN message_headers ON id = msg_id \
             WHERE area = ?1 AND number = ?2",
        )?
        .query_row(params![area, number], row_to_header)
        .optional()?;
    row.map(|header| with_attachments(conn, header)).transpose()
}

fn do_places(conn: &Reader<'_>, id: message::Id) -> Result<Vec<message::Name>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT area, number FROM places JOIN message_headers ON id = msg_id \
         WHERE msg_id = ?1 ORDER BY area = '/' || to_call DESC",
    )?;
    let rows = stmt.query_map(params![i64::from(id.0)], row_to_name)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn with_attachments(
    conn: &Reader<'_>,
    header: message::Header,
) -> Result<message::Header, StoreError> {
    let attachments = load_attachments(conn, header.id)?;
    Ok(message::Header { attachments, ..header })
}

fn stored_body(row: &Row<'_>) -> rusqlite::Result<Bytes> {
    Ok(Bytes::copy_from_slice(row.get_ref(0)?.as_bytes()?))
}

fn do_read_body(conn: &Reader<'_>, id: message::Id) -> Result<Bytes, Error> {
    let body = conn
        .prepare_cached("SELECT body FROM message_bodies WHERE msg_id = ?1")
        .and_then(|mut stmt| stmt.query_row(params![i64::from(id.0)], stored_body).optional())
        .map_err(StoreError::from)?;
    Ok(body.ok_or(Refusal::NotFound(id))?)
}

fn do_read_attachment(
    conn: &Reader<'_>,
    msg_id: message::Id,
    index: usize,
) -> Result<Vec<u8>, Error> {
    let data = conn
        .prepare_cached("SELECT data FROM attachment_data WHERE msg_id = ?1 AND idx = ?2")
        .and_then(|mut stmt| {
            stmt.query_row(params![msg_id.0, param_usize(index)], |row| row.get(0)).optional()
        })
        .map_err(StoreError::from)?;
    Ok(data.ok_or(Refusal::NoAttachment { id: msg_id, index })?)
}

fn do_list_addressed(
    conn: &Reader<'_>,
    to: &str,
    msg_type: message::Type,
    since_id: message::Id,
    limit: usize,
) -> Result<Vec<message::Entry>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT message_headers.*, area, number FROM message_headers \
             JOIN places ON msg_id = id AND area = '/' || to_call \
             WHERE to_call = ?1 AND msg_type = ?2 AND killed = 0 AND id > ?3 \
             ORDER BY id ASC LIMIT ?4",
    )?;

    let msg_type = msg_type.to_string();
    let rows = stmt.query_map(
        params![to, msg_type, i64::from(since_id.0), param_usize(limit)],
        row_to_entry,
    )?;

    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn do_list_sent(
    conn: &Reader<'_>,
    area: &str,
    since_id: message::Id,
    limit: usize,
) -> Result<Vec<message::Entry>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT message_headers.*, area, number FROM places \
             JOIN message_headers ON id = msg_id \
             WHERE area = ?1 AND killed = 0 AND id > ?2 \
             ORDER BY id ASC LIMIT ?3",
    )?;

    let rows =
        stmt.query_map(params![area, i64::from(since_id.0), param_usize(limit)], row_to_entry)?;

    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[cfg(test)]
fn do_list_all(
    conn: &Reader<'_>,
    since_id: message::Id,
    limit: usize,
) -> Result<Vec<message::Header>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT * FROM message_headers \
             WHERE killed = 0 AND id > ?1 ORDER BY id ASC LIMIT ?2",
    )?;

    let rows = stmt.query_map(params![i64::from(since_id.0), param_usize(limit)], row_to_header)?;

    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn do_count_new_for(conn: &Reader<'_>, call: &str) -> rusqlite::Result<usize> {
    conn.prepare_cached(
        "SELECT COUNT(*) FROM message_headers \
         WHERE to_call = ?1 AND msg_type = 'P' AND read_at IS NULL AND killed = 0",
    )?
    .query_row(params![call], |row| row.get::<_, i64>(0).and_then(column_usize))
}

fn do_has_bid(conn: &Reader<'_>, bid: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT 1 FROM msg_bids WHERE bid = ?1")?
        .query_row(params![bid], |_| Ok(()))
        .optional()
        .map(|opt| opt.is_some())
}

#[cfg(test)]
fn do_message_count(conn: &Reader<'_>) -> rusqlite::Result<usize> {
    conn.prepare_cached("SELECT COUNT(*) FROM message_headers WHERE killed = 0")?
        .query_row([], |row| row.get::<_, i64>(0).and_then(column_usize))
}

// -- Send queue operations ---------------------------------------------------

fn do_enqueue_for_remotes(
    tx: &Transaction<'_>,
    msg_id: message::Id,
    remotes: &[station::Id],
    now: Timestamp,
) -> Result<(), StoreError> {
    let now = urf::store::db_timestamp(now);
    for remote in remotes {
        tx.prepare_cached(
            "INSERT OR IGNORE INTO send_queue (remote_id, msg_id, created) \
             VALUES (?1, ?2, ?3)",
        )?
        .execute(params![remote.to_string(), i64::from(msg_id.0), now])?;
    }
    Ok(())
}

fn do_confirm_sent(
    tx: &Transaction<'_>,
    msg_id: message::Id,
    remote: &station::Id,
    now: Timestamp,
) -> Result<(), StoreError> {
    tx.prepare_cached("DELETE FROM send_queue WHERE remote_id = ?1 AND msg_id = ?2")?
        .execute(params![remote.to_string(), i64::from(msg_id.0)])?;

    let remaining: i64 = tx
        .prepare_cached("SELECT COUNT(*) FROM send_queue WHERE msg_id = ?1")?
        .query_row(params![i64::from(msg_id.0)], |row| row.get(0))?;

    if remaining == 0 {
        let now = urf::store::db_timestamp(now);
        tx.prepare_cached(
            "UPDATE message_headers SET forwarded_at = ?1 \
             WHERE id = ?2 AND forwarded_at IS NULL AND killed = 0 AND delivered = 0",
        )?
        .execute(params![now, i64::from(msg_id.0)])?;
    }
    Ok(())
}

fn do_pending_for_remote(
    conn: &Reader<'_>,
    remote: &station::Id,
) -> Result<Vec<message::Id>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT sq.msg_id FROM send_queue sq \
             JOIN message_headers mh ON sq.msg_id = mh.id \
             WHERE sq.remote_id = ?1 \
               AND mh.killed = 0 \
               AND mh.held = 0 \
               AND mh.delivered = 0 \
             ORDER BY sq.msg_id",
    )?;

    let rows = stmt.query_map(params![remote.to_string()], |row| Ok(message::Id(row.get(0)?)))?;

    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn do_all_headers(conn: &Reader<'_>) -> Result<Vec<message::Header>, StoreError> {
    let mut stmt = conn.prepare_cached("SELECT * FROM message_headers ORDER BY id ASC")?;

    let rows = stmt.query_map([], row_to_header)?;

    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn entries(
    conn: &Reader<'_>,
    sql: &str,
    params: Vec<Value>,
) -> Result<Vec<message::Entry>, StoreError> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params), row_to_entry)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn headers(
    conn: &Reader<'_>,
    sql: &str,
    params: Vec<Value>,
) -> Result<Vec<message::Header>, StoreError> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params), row_to_header)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn expired_query(lifetimes: &Lifetimes) -> (String, Vec<Value>) {
    let at = |t: Timestamp| Value::Text(urf::store::db_timestamp(t));
    let mut params = vec![at(lifetimes.personal), at(lifetimes.traffic)];
    let mut cases = String::new();
    for (column, named) in [
        ("from_call", &lifetimes.bulletin_from),
        ("to_call", &lifetimes.bulletin_to),
        ("at_bbs", &lifetimes.bulletin_at),
    ] {
        for (call, cutoff) in named {
            cases.push_str(&format!(" WHEN upper({column}) = ? THEN ?"));
            params.push(Value::Text(call.to_ascii_uppercase()));
            params.push(at(*cutoff));
        }
    }
    params.push(at(lifetimes.bulletin));
    let bulletin =
        if cases.is_empty() { "?".to_owned() } else { format!("CASE{cases} ELSE ? END") };
    let sql = format!(
        "{ENTRIES} WHERE killed = 0 AND (\
         (msg_type = 'P' AND COALESCE(read_at, forwarded_at, created) < ?) \
         OR (msg_type = 'T' AND COALESCE(forwarded_at, read_at, created) < ?) \
         OR (msg_type = 'B' AND created < {bulletin})) ORDER BY id"
    );
    (sql, params)
}

fn do_traffic(conn: &Reader<'_>) -> Result<Traffic, StoreError> {
    let sql = "SELECT \
         COALESCE(SUM(killed = 0 AND held = 0 AND msg_type = 'P'), 0), \
         COALESCE(SUM(killed = 0 AND held = 0 AND msg_type = 'B'), 0), \
         COALESCE(SUM(killed = 0 AND held = 0 AND msg_type = 'T'), 0), \
         COALESCE(SUM(killed = 0 AND held = 1), 0), \
         COALESCE(SUM(killed = 1), 0) \
         FROM message_headers";
    let mut stmt = conn.prepare_cached(sql)?;
    Ok(stmt.query_row([], |row| {
        Ok(Traffic {
            personal: column_usize(row.get(0)?)?,
            bulletins: column_usize(row.get(1)?)?,
            traffic: column_usize(row.get(2)?)?,
            held: column_usize(row.get(3)?)?,
            killed: column_usize(row.get(4)?)?,
        })
    })?)
}

fn do_sequences(
    conn: &Reader<'_>,
    operator: &station::Callsign,
) -> Result<Vec<Sequence>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT area, name, COUNT(*) FROM sequences WHERE operator = ?1 \
         GROUP BY area, name ORDER BY area, name",
    )?;
    let rows = stmt.query_map(params![operator.as_str()], |row| {
        let name: String = row.get(1)?;
        Ok(Sequence {
            area: area(&row.get::<_, String>(0)?)?,
            name: name.parse().map_err(|e: sequence::NotAName| corrupt(e.to_string()))?,
            members: column_usize(row.get(2)?)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn do_categories(
    conn: &Reader<'_>,
    operator: Option<&station::Callsign>,
) -> Result<Vec<Category>, StoreError> {
    let sql = format!(
        "SELECT to_call, COUNT(*), MIN(number), MAX(number), COUNT(*) - COUNT(sequences.msg_id) \
         FROM message_headers \
         JOIN places ON places.msg_id = id AND places.area = '/' || to_call \
         LEFT JOIN sequences ON operator = ?1 AND sequences.area = places.area \
         AND name = ?2 AND sequences.msg_id = id \
         WHERE msg_type = 'B' AND killed = 0 AND NOT {EMAIL_DST} \
         GROUP BY to_call ORDER BY to_call"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let operator = operator.map(station::Callsign::as_str);
    let seen = sequence::Name::seen();
    let rows = stmt.query_map(params![operator, seen.as_str()], |row| {
        Ok(Category {
            name: message::Recipient::from(row.get::<_, String>(0)?),
            count: column_usize(row.get(1)?)?,
            low: row.get(2).and_then(number)?,
            high: row.get(3).and_then(number)?,
            new: column_usize(row.get(4)?)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn do_search(conn: &Reader<'_>, text: &str, skip: usize, take: usize) -> Result<Found, StoreError> {
    let matching = format!(
        "WHERE ?1 = '' \
         OR instr(upper(from_call), ?1) > 0 \
         OR instr(upper(CASE WHEN {EMAIL_DST} THEN 'SMTP:' || at_bbs ELSE to_call END), ?1) > 0 \
         OR instr(upper(bid), ?1) > 0 \
         OR instr(upper(subject), ?1) > 0"
    );
    let page = format!("{ENTRIES} {matching} ORDER BY id DESC LIMIT ?2 OFFSET ?3");
    conn.snapshot(|tx| {
        let total = tx
            .prepare_cached(&format!("SELECT COUNT(*) FROM message_headers {matching}"))?
            .query_row(params![text], |row| row.get::<_, i64>(0).and_then(column_usize))?;
        let entries = entries(
            tx,
            &page,
            vec![
                Value::Text(text.to_owned()),
                Value::from(param_usize(take)),
                Value::from(param_usize(skip)),
            ],
        )?;
        Ok(Found { total, entries })
    })
}

fn do_unforwarded_email(conn: &Reader<'_>, relay: Value) -> Result<Vec<message::Id>, StoreError> {
    let sql = format!(
        "SELECT id FROM message_headers \
         WHERE forwarded_at IS NULL AND killed = 0 AND held = 0 \
         AND ({EMAIL_DST} OR at_bbs = ? COLLATE NOCASE) ORDER BY id ASC"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([relay], |row| Ok(message::Id(row.get(0)?)))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[cfg(test)]
mod tests;
