// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! SQLite-backed message store using [`DbActor`] closure-dispatch.
//!
//! All mutable state — the [`rusqlite::Connection`] — lives on a dedicated
//! OS thread owned by the [`DbActor`].  Callers interact through [`Handle`],
//! which dispatches closures to the actor via `call()` (request-reply),
//! propagating errors structurally.

use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};

use crate::store::actor::DbActor;
use crate::store::error::StoreError;
use crate::store::schema::MESSAGE_SCHEMA;
use crate::types::message;
use crate::types::station;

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
    db: DbActor,
}

impl Handle {
    /// Open (or create) a SQLite message store at `path` and spawn the
    /// actor thread that owns the connection.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let db = DbActor::open(path, MESSAGE_SCHEMA, "msg-store")?;
        let handle = Self { db };
        handle.add_routed_at()?;
        Ok(handle)
    }

    /// Give a store written before routing was recorded the column for
    /// it, with every message in it already considered.
    ///
    /// `CREATE TABLE IF NOT EXISTS` leaves an older table as it found
    /// it, so the column has to be added on the way past.  Messages
    /// that predate it were routed or not under the old rules and
    /// cannot be reconsidered now -- their partners may have had them
    /// already -- so they count as done.
    fn add_routed_at(&self) -> Result<(), StoreError> {
        self.db.call(|conn| {
            let present: bool = conn
                .prepare(
                    "SELECT 1 FROM pragma_table_info('message_headers') WHERE name = 'routed_at'",
                )
                .and_then(|mut stmt| stmt.exists([]))
                .map_err(|e| StoreError::Database(format!("routed_at check: {e}")))?;
            if !present {
                conn.execute_batch(
                    "ALTER TABLE message_headers ADD COLUMN routed_at TEXT;\n\
                     UPDATE message_headers SET routed_at = created WHERE routed_at IS NULL;",
                )
                .map_err(|e| StoreError::Database(format!("add routed_at: {e}")))?;
            }
            // After the column either way: a partial index naming it
            // cannot be in the schema batch, which runs against a table
            // that may predate it.
            conn.execute_batch(
                "CREATE INDEX IF NOT EXISTS message_headers_unrouted \
                     ON message_headers (id) WHERE routed_at IS NULL;",
            )
            .map_err(|e| StoreError::Database(format!("unrouted index: {e}")))?;
            Ok(())
        })?
    }

    // -- Routing -------------------------------------------------------------

    /// Messages the forward engine has not yet considered, oldest first.
    pub fn unrouted(&self) -> Result<Vec<message::Id>, StoreError> {
        self.db.call(|conn| {
            let mut stmt = conn
                .prepare("SELECT id FROM message_headers WHERE routed_at IS NULL ORDER BY id")
                .map_err(|e| StoreError::Database(format!("unrouted: {e}")))?;
            let ids = stmt
                .query_map([], |row| row.get::<_, i64>(0))
                .map_err(|e| StoreError::Database(format!("unrouted: {e}")))?
                .collect::<Result<Vec<i64>, _>>()
                .map_err(|e| StoreError::Database(format!("unrouted: {e}")))?;
            Ok(ids.into_iter().map(|id| message::Id(id as u32)).collect())
        })?
    }

    /// Queue a message for each remote and record that it was
    /// considered, in one transaction.
    ///
    /// The two together or neither: a message queued but not marked
    /// would be queued again on the next scan, and one marked but not
    /// queued would never be sent (usrv-3gx).
    pub fn enqueue_and_mark_routed(
        &self,
        msg_id: message::Id,
        remotes: Vec<station::Id>,
    ) -> Result<(), StoreError> {
        self.db.call(move |conn| {
            let tx = conn
                .unchecked_transaction()
                .map_err(|e| StoreError::Database(format!("routing transaction: {e}")))?;
            let now = now_iso8601();
            for remote in &remotes {
                tx.execute(
                    "INSERT OR IGNORE INTO send_queue (remote_id, msg_id, created) \
                     VALUES (?1, ?2, ?3)",
                    params![remote.to_string(), msg_id.0 as i64, now],
                )
                .map_err(|e| StoreError::Database(format!("enqueue: {e}")))?;
            }
            tx.execute(
                "UPDATE message_headers SET routed_at = ?1 WHERE id = ?2",
                params![now, msg_id.0 as i64],
            )
            .map_err(|e| StoreError::Database(format!("mark routed: {e}")))?;
            tx.commit().map_err(|e| StoreError::Database(format!("routing commit: {e}")))
        })?
    }

    /// Run periodic maintenance (purge killed messages, expire old BIDs).
    ///
    /// Returns `(purged_count, expired_bid_count)`.
    pub fn run_housekeeping(
        &self,
        bid_max_age: SignedDuration,
    ) -> Result<(usize, usize), StoreError> {
        self.db.call(move |conn| do_run_housekeeping(conn, bid_max_age))?
    }

    // -- Write ---------------------------------------------------------------

    /// Create a new message with the given header and body text.
    ///
    /// The store assigns a [`message::Id`] and returns it.
    pub fn create_message(
        &self,
        header: message::Header,
        body: &str,
    ) -> Result<message::Id, StoreError> {
        let body = body.to_string();
        self.db.call(move |conn| do_create_message(conn, header, &body, &[]))?
    }

    /// Create a new message with attachments.
    pub fn create_message_with_attachments(
        &self,
        header: message::Header,
        body: &str,
        attachment_data: &[Vec<u8>],
    ) -> Result<message::Id, StoreError> {
        let body = body.to_string();
        let attachment_data = attachment_data.to_vec();
        self.db.call(move |conn| do_create_message(conn, header, &body, &attachment_data))?
    }

    /// Mark a message as killed.  Fails if the caller lacks authority.
    pub fn kill_message(
        &self,
        id: message::Id,
        caller: &str,
        is_sysop: bool,
    ) -> Result<(), StoreError> {
        let caller = caller.to_string();
        self.db.call(move |conn| do_kill_message(conn, id, &caller, is_sysop))?
    }

    /// Place a message on hold (sysop action).
    pub fn hold_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.db.call(move |conn| do_hold(conn, id))?
    }

    /// Release a held message.
    pub fn unhold_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.db.call(move |conn| do_unhold(conn, id))?
    }

    /// Mark a message as read by its recipient.
    pub fn mark_read(&self, id: message::Id) -> Result<(), StoreError> {
        self.db.call(move |conn| {
            let now = now_iso8601();
            conn.execute(
                "UPDATE message_headers SET read = 1, read_at = ?1 WHERE id = ?2",
                params![now, id.0 as i64],
            )
            .map(|_| ())
            .map_err(|e| StoreError::Database(format!("mark_read({id}): {e}")))
        })?
    }

    /// Mark a message as delivered (NTS confirmed delivery).
    pub fn mark_delivered(&self, id: message::Id) -> Result<(), StoreError> {
        self.db.call(move |conn| {
            conn.execute(
                "UPDATE message_headers SET delivered = 1 WHERE id = ?1 AND killed = 0",
                params![id.0 as i64],
            )
            .map(|_| ())
            .map_err(|e| StoreError::Database(format!("mark_delivered({id}): {e}")))
        })?
    }

    /// Reverse a kill, restoring the message to its prior state.
    pub fn unkill_message(&self, id: message::Id) -> Result<(), StoreError> {
        self.db.call(move |conn| do_unkill(conn, id))?
    }

    /// Kill multiple messages by ID.
    pub fn kill_by_ids(&self, ids: &[message::Id]) -> Result<(), StoreError> {
        let ids = ids.to_vec();
        self.db.call(move |conn| do_kill_by_ids(conn, &ids))?
    }

    /// Permanently remove all killed messages from the store.
    pub fn purge_killed(&self) -> Result<Vec<message::Id>, StoreError> {
        self.db.call(do_purge_killed)?
    }

    /// Remove BIDs older than `max_age` relative to `now`.
    pub fn expire_bids(
        &self,
        max_age: SignedDuration,
        now: Timestamp,
    ) -> Result<usize, StoreError> {
        self.db.call(move |conn| do_expire_bids(conn, max_age, now))?
    }

    /// Override the next message ID counter.
    ///
    /// Rejects values that would collide with existing IDs.
    pub fn set_next_id(&self, id: message::Id) -> Result<(), StoreError> {
        self.db.call(move |conn| do_set_next_id(conn, id))?
    }

    /// Store raw attachment data for the given message and attachment index.
    pub fn store_attachment(
        &self,
        msg_id: message::Id,
        index: usize,
        data: &[u8],
    ) -> Result<(), StoreError> {
        let data = data.to_vec();
        self.db.call(move |conn| do_store_attachment(conn, msg_id, index, &data))?
    }

    // -- Read ----------------------------------------------------------------

    /// Retrieve a single message header by ID.
    pub fn get_header(&self, id: message::Id) -> Result<Option<message::Header>, StoreError> {
        self.db.call(move |conn| do_get_header(conn, id))?
    }

    /// Read the body text of a message.
    pub fn read_body(&self, id: message::Id) -> Result<String, StoreError> {
        self.db.call(move |conn| do_read_body(conn, id))?
    }

    /// Read raw attachment data.
    pub fn read_attachment(
        &self,
        msg_id: message::Id,
        index: usize,
    ) -> Result<Vec<u8>, StoreError> {
        self.db.call(move |conn| do_read_attachment(conn, msg_id, index))?
    }

    /// List personal messages for a user, starting after `since_id`, up to `limit`.
    pub fn list_for_user(
        &self,
        call: &str,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| do_list_for_user(conn, &call, since_id, limit))?
    }

    /// List bulletins in a category, starting after `since_id`, up to `limit`.
    pub fn list_bulletins(
        &self,
        category: &str,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError> {
        let category = category.to_string();
        self.db.call(move |conn| do_list_bulletins(conn, &category, since_id, limit))?
    }

    /// List all messages starting after `since_id`, up to `limit`.
    pub fn list_all(
        &self,
        since_id: message::Id,
        limit: usize,
    ) -> Result<Vec<message::Header>, StoreError> {
        self.db.call(move |conn| do_list_all(conn, since_id, limit))?
    }

    /// Count unread personal messages for a user.
    pub fn count_new_for(&self, call: &str) -> Result<usize, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| do_count_new_for(conn, &call))?
    }

    /// Check whether a BID already exists.
    pub fn has_bid(&self, bid: &str) -> Result<bool, StoreError> {
        let bid = bid.to_string();
        self.db.call(move |conn| do_has_bid(conn, &bid))?
    }

    /// Return the total number of live (non-killed) messages.
    pub fn message_count(&self) -> Result<usize, StoreError> {
        self.db.call(do_message_count)?
    }

    /// Return all message headers (owned).
    pub fn all_headers(&self) -> Result<Vec<message::Header>, StoreError> {
        self.db.call(do_all_headers)?
    }

    /// Return the next message ID that will be assigned.
    pub fn next_id(&self) -> Result<message::Id, StoreError> {
        self.db.call(do_next_id)?
    }

    // -- Send queue ----------------------------------------------------------

    /// Add a message to the send queue for the given remotes.
    pub fn enqueue_for_remotes(
        &self,
        msg_id: message::Id,
        remotes: Vec<station::Id>,
    ) -> Result<(), StoreError> {
        self.db.call(move |conn| do_enqueue_for_remotes(conn, msg_id, &remotes))?
    }

    /// Confirm successful delivery of a message to a remote.
    ///
    /// Deletes the queue entry.  If no queue entries remain for this message,
    /// atomically sets `forwarded_at` (unless killed or delivered).
    pub fn confirm_sent(
        &self,
        msg_id: message::Id,
        remote: &station::Id,
    ) -> Result<(), StoreError> {
        let remote = remote.clone();
        self.db.call(move |conn| do_confirm_sent(conn, msg_id, &remote))?
    }

    /// Return message IDs pending delivery for a remote.
    ///
    /// Excludes killed, held, and delivered messages.
    pub fn pending_for_remote(&self, remote: &station::Id) -> Result<Vec<message::Id>, StoreError> {
        let remote = remote.clone();
        self.db.call(move |conn| do_pending_for_remote(conn, &remote))?
    }

    /// Record a delivery attempt timestamp for a queue entry.
    pub fn record_delivery_attempt(
        &self,
        msg_id: message::Id,
        remote: &station::Id,
    ) -> Result<(), StoreError> {
        let remote = remote.clone();
        self.db.call(move |conn| {
            conn.execute(
                "UPDATE send_queue SET last_delivery_attempt = ?1 \
                 WHERE remote_id = ?2 AND msg_id = ?3",
                params![now_iso8601(), remote.to_string(), msg_id.0 as i64],
            )
            .map(|_| ())
            .map_err(|e| {
                StoreError::Database(format!("record_delivery_attempt({msg_id}, {remote}): {e}"))
            })
        })?
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

fn msg_type_to_str(t: &message::Type) -> &'static str {
    match t {
        message::Type::Personal => "P",
        message::Type::Bulletin => "B",
        message::Type::Traffic => "T",
    }
}

fn now_iso8601() -> String {
    Timestamp::now().to_string()
}

use crate::store::parse_db_timestamp;

/// Map a rusqlite row to a [`message::Header`].
///
/// Attachment metadata is _not_ loaded here; callers must populate it
/// separately via [`load_attachments`].
fn row_to_header(row: &rusqlite::Row<'_>) -> rusqlite::Result<message::Header> {
    let id: i64 = row.get("id")?;
    let msg_type_str: String = row.get("msg_type")?;
    let body_length: i64 = row.get("body_length")?;
    let created_str: String = row.get("created")?;
    let read_at_str: Option<String> = row.get("read_at")?;
    let forwarded_at_str: Option<String> = row.get("forwarded_at")?;
    let read: bool = row.get("read")?;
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

    Ok(message::Header {
        id: message::Id(id as u32),
        msg_type,
        from: row.get("from_call")?,
        to: row.get("to_call")?,
        at: row.get("at_bbs")?,
        bid: row.get("bid")?,
        subject: row.get("subject")?,
        body_length: body_length as usize,
        created: parse_db_timestamp(&created_str),
        read_at: read_at_str.as_deref().map(parse_db_timestamp),
        forwarded_at: forwarded_at_str.as_deref().map(parse_db_timestamp),
        attachments: Vec::new(),
        read,
        killed,
        held,
        delivered,
    })
}

fn load_attachments(
    conn: &Connection,
    msg_id: message::Id,
) -> Result<Vec<message::Attachment>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT name, content_type, size FROM attachments \
             WHERE msg_id = ?1 ORDER BY idx",
        )
        .map_err(|e| StoreError::Database(format!("load_attachments prepare: {e}")))?;

    let rows = stmt
        .query_map(params![msg_id.0 as i64], |row| {
            let size: i64 = row.get(2)?;
            Ok(message::Attachment {
                name: row.get(0)?,
                content_type: row.get(1)?,
                size: size as usize,
            })
        })
        .map_err(|e| StoreError::Database(format!("load_attachments query: {e}")))?;

    Ok(rows.filter_map(Result::ok).collect())
}

fn do_next_id(conn: &Connection) -> Result<message::Id, StoreError> {
    // Check the meta table first.
    let from_meta: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = 'next_id'", [], |row| row.get(0))
        .optional()
        .map_err(|e| StoreError::Database(format!("next_id meta: {e}")))?;

    if let Some(val) = from_meta
        && let Ok(n) = val.parse::<u32>()
    {
        return Ok(message::Id(n));
    }

    // Fall back to max(id) + 1.
    let max_id: i64 = conn
        .query_row("SELECT COALESCE(MAX(id), 0) FROM message_headers", [], |row| row.get(0))
        .map_err(|e| StoreError::Database(format!("next_id max: {e}")))?;

    Ok(message::Id(max_id as u32 + 1))
}

// -- Transactional write operations -----------------------------------------

fn do_create_message(
    conn: &Connection,
    mut header: message::Header,
    body: &str,
    attachment_data: &[Vec<u8>],
) -> Result<message::Id, StoreError> {
    let tx =
        conn.unchecked_transaction().map_err(|e| StoreError::Database(format!("begin: {e}")))?;

    if !header.bid.is_empty() {
        tx.execute(
            "INSERT INTO msg_bids (bid, created) VALUES (?1, ?2)",
            params![header.bid, header.created.to_string()],
        )
        .map_err(|e| match e {
            rusqlite::Error::SqliteFailure(f, _)
                if f.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                StoreError::DuplicateBid(header.bid.clone())
            }
            e => StoreError::Database(format!("insert bid: {e}")),
        })?;
    }

    let id = do_next_id(&tx)?;
    header.id = id;

    let id_val = id.0 as i64;
    let msg_type = msg_type_to_str(&header.msg_type);

    tx.execute(
        "INSERT INTO message_headers \
         (id, msg_type, from_call, to_call, at_bbs, bid, subject, \
          body_length, created, read_at, forwarded_at, \
          read, killed, held, delivered) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, \
                 ?12, ?13, ?14, ?15)",
        params![
            id_val,
            msg_type,
            header.from,
            header.to,
            header.at,
            header.bid,
            header.subject,
            header.body_length as i64,
            header.created.to_string(),
            header.read_at.map(|dt| dt.to_string()),
            header.forwarded_at.map(|dt| dt.to_string()),
            header.read,
            header.killed,
            header.held,
            header.delivered,
        ],
    )
    .map_err(|e| StoreError::Database(format!("insert header: {e}")))?;

    tx.execute("INSERT INTO message_bodies (msg_id, body) VALUES (?1, ?2)", params![id_val, body])
        .map_err(|e| StoreError::Database(format!("insert body: {e}")))?;

    for (idx, data) in attachment_data.iter().enumerate() {
        let att = header.attachments.get(idx).cloned().unwrap_or(message::Attachment {
            name: format!("attachment_{idx}"),
            content_type: "application/octet-stream".to_string(),
            size: data.len(),
        });
        tx.execute(
            "INSERT INTO attachments (msg_id, idx, name, content_type, size) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id_val, idx as i64, att.name, att.content_type, att.size as i64],
        )
        .map_err(|e| StoreError::Database(format!("insert attachment meta: {e}")))?;

        tx.execute(
            "INSERT INTO attachment_data (msg_id, idx, data) VALUES (?1, ?2, ?3)",
            params![id_val, idx as i64, data.as_slice()],
        )
        .map_err(|e| StoreError::Database(format!("insert attachment data: {e}")))?;
    }

    // Advance next_id.
    let new_next = id.0 + 1;
    tx.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('next_id', ?1)",
        params![new_next.to_string()],
    )
    .map_err(|e| StoreError::Database(format!("advance next_id: {e}")))?;

    tx.commit().map_err(|e| StoreError::Database(format!("commit: {e}")))?;

    Ok(id)
}

fn do_kill_message(
    conn: &Connection,
    id: message::Id,
    caller: &str,
    is_sysop: bool,
) -> Result<(), StoreError> {
    let tx =
        conn.unchecked_transaction().map_err(|e| StoreError::Database(format!("begin: {e}")))?;

    let header = do_get_header(&tx, id)?
        .ok_or_else(|| StoreError::Logic(format!("message {id} not found")))?;

    if !is_sysop && header.from != caller && header.to != caller {
        return Err(StoreError::Logic("Not authorized to kill this message.".into()));
    }

    tx.execute("UPDATE message_headers SET killed = 1 WHERE id = ?1", params![id.0 as i64])
        .map_err(|e| StoreError::Database(format!("kill_message: {e}")))?;

    tx.commit().map_err(|e| StoreError::Database(format!("commit: {e}")))?;
    Ok(())
}

fn do_hold(conn: &Connection, id: message::Id) -> Result<(), StoreError> {
    conn.execute("UPDATE message_headers SET held = 1 WHERE id = ?1", params![id.0 as i64])
        .map_err(|e| StoreError::Database(format!("hold_message: {e}")))?;
    Ok(())
}

fn do_unhold(conn: &Connection, id: message::Id) -> Result<(), StoreError> {
    conn.execute("UPDATE message_headers SET held = 0 WHERE id = ?1", params![id.0 as i64])
        .map_err(|e| StoreError::Database(format!("unhold_message: {e}")))?;
    Ok(())
}

fn do_unkill(conn: &Connection, id: message::Id) -> Result<(), StoreError> {
    conn.execute("UPDATE message_headers SET killed = 0 WHERE id = ?1", params![id.0 as i64])
        .map_err(|e| StoreError::Database(format!("unkill_message: {e}")))?;
    Ok(())
}

fn do_kill_by_ids(conn: &Connection, ids: &[message::Id]) -> Result<(), StoreError> {
    let tx =
        conn.unchecked_transaction().map_err(|e| StoreError::Database(format!("begin: {e}")))?;

    for &id in ids {
        tx.execute("UPDATE message_headers SET killed = 1 WHERE id = ?1", params![id.0 as i64])
            .map_err(|e| StoreError::Database(format!("kill id {id}: {e}")))?;
    }

    tx.commit().map_err(|e| StoreError::Database(format!("commit: {e}")))?;
    Ok(())
}

fn do_purge_killed(conn: &Connection) -> Result<Vec<message::Id>, StoreError> {
    let tx =
        conn.unchecked_transaction().map_err(|e| StoreError::Database(format!("begin: {e}")))?;

    let ids: Vec<message::Id> = {
        let mut stmt = tx
            .prepare("SELECT id FROM message_headers WHERE killed = 1")
            .map_err(|e| StoreError::Database(format!("purge select: {e}")))?;
        stmt.query_map([], |row| {
            let id: i64 = row.get(0)?;
            Ok(message::Id(id as u32))
        })
        .map_err(|e| StoreError::Database(format!("purge query: {e}")))?
        .filter_map(Result::ok)
        .collect()
    };

    for &id in &ids {
        let id_val = id.0 as i64;
        tx.execute("DELETE FROM send_queue WHERE msg_id = ?1", params![id_val])
            .map_err(|e| StoreError::Database(format!("purge send_queue: {e}")))?;
        tx.execute("DELETE FROM attachment_data WHERE msg_id = ?1", params![id_val])
            .map_err(|e| StoreError::Database(format!("purge attachment_data: {e}")))?;
        tx.execute("DELETE FROM attachments WHERE msg_id = ?1", params![id_val])
            .map_err(|e| StoreError::Database(format!("purge attachments: {e}")))?;
        tx.execute("DELETE FROM message_bodies WHERE msg_id = ?1", params![id_val])
            .map_err(|e| StoreError::Database(format!("purge bodies: {e}")))?;
        tx.execute("DELETE FROM message_headers WHERE id = ?1", params![id_val])
            .map_err(|e| StoreError::Database(format!("purge headers: {e}")))?;
    }

    tx.commit().map_err(|e| StoreError::Database(format!("commit: {e}")))?;

    Ok(ids)
}

fn do_expire_bids(
    conn: &Connection,
    max_age: SignedDuration,
    now: Timestamp,
) -> Result<usize, StoreError> {
    let cutoff = (now - max_age).to_string();
    let count = conn
        .execute("DELETE FROM msg_bids WHERE created < ?1", params![cutoff])
        .map_err(|e| StoreError::Database(format!("expire_bids: {e}")))?;
    Ok(count)
}

fn do_run_housekeeping(
    conn: &Connection,
    bid_max_age: SignedDuration,
) -> Result<(usize, usize), StoreError> {
    let tx =
        conn.unchecked_transaction().map_err(|e| StoreError::Database(format!("begin: {e}")))?;

    // Purge killed messages.
    let killed_ids: Vec<i64> = {
        let mut stmt = tx
            .prepare("SELECT id FROM message_headers WHERE killed = 1")
            .map_err(|e| StoreError::Database(format!("housekeeping select: {e}")))?;
        stmt.query_map([], |row| row.get(0))
            .map_err(|e| StoreError::Database(format!("housekeeping query: {e}")))?
            .filter_map(Result::ok)
            .collect()
    };

    let purged = killed_ids.len();
    for id in &killed_ids {
        tx.execute("DELETE FROM send_queue WHERE msg_id = ?1", params![id])
            .map_err(|e| StoreError::Database(format!("housekeeping del send_queue: {e}")))?;
        tx.execute("DELETE FROM attachment_data WHERE msg_id = ?1", params![id])
            .map_err(|e| StoreError::Database(format!("housekeeping del att_data: {e}")))?;
        tx.execute("DELETE FROM attachments WHERE msg_id = ?1", params![id])
            .map_err(|e| StoreError::Database(format!("housekeeping del att: {e}")))?;
        tx.execute("DELETE FROM message_bodies WHERE msg_id = ?1", params![id])
            .map_err(|e| StoreError::Database(format!("housekeeping del body: {e}")))?;
        tx.execute("DELETE FROM message_headers WHERE id = ?1", params![id])
            .map_err(|e| StoreError::Database(format!("housekeeping del hdr: {e}")))?;
    }

    // Expire old BIDs.
    let cutoff = (Timestamp::now() - bid_max_age).to_string();
    let expired = tx
        .execute("DELETE FROM msg_bids WHERE created < ?1", params![cutoff])
        .map_err(|e| StoreError::Database(format!("housekeeping del bids: {e}")))?;

    tx.commit().map_err(|e| StoreError::Database(format!("commit: {e}")))?;

    Ok((purged, expired))
}

fn do_set_next_id(conn: &Connection, id: message::Id) -> Result<(), StoreError> {
    // Reject if the requested ID would collide with existing messages.
    let max_id: i64 = conn
        .query_row("SELECT COALESCE(MAX(id), 0) FROM message_headers", [], |row| row.get(0))
        .map_err(|e| StoreError::Database(format!("set_next_id max: {e}")))?;

    if (id.0 as i64) <= max_id {
        return Err(StoreError::Logic(format!(
            "next_id {} must be greater than current max id {}",
            id.0, max_id
        )));
    }

    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('next_id', ?1)",
        params![id.0.to_string()],
    )
    .map_err(|e| StoreError::Database(format!("set_next_id: {e}")))?;

    Ok(())
}

fn do_store_attachment(
    conn: &Connection,
    msg_id: message::Id,
    index: usize,
    data: &[u8],
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT OR REPLACE INTO attachment_data (msg_id, idx, data) VALUES (?1, ?2, ?3)",
        params![msg_id.0 as i64, index as i64, data],
    )
    .map_err(|e| StoreError::Database(format!("store_attachment: {e}")))?;
    Ok(())
}

// -- Read operations --------------------------------------------------------

fn do_get_header(
    conn: &Connection,
    id: message::Id,
) -> Result<Option<message::Header>, StoreError> {
    let row = conn
        .query_row(
            "SELECT * FROM message_headers WHERE id = ?1",
            params![id.0 as i64],
            row_to_header,
        )
        .optional()
        .map_err(|e| StoreError::Database(format!("get_header: {e}")))?;

    match row {
        Some(mut header) => {
            header.attachments = load_attachments(conn, id)?;
            Ok(Some(header))
        }
        None => Ok(None),
    }
}

fn do_read_body(conn: &Connection, id: message::Id) -> Result<String, StoreError> {
    conn.query_row(
        "SELECT body FROM message_bodies WHERE msg_id = ?1",
        params![id.0 as i64],
        |row| row.get(0),
    )
    .optional()
    .map_err(|e| StoreError::Database(format!("read_body: {e}")))?
    .ok_or_else(|| StoreError::Logic(format!("body for {id} not found")))
}

fn do_read_attachment(
    conn: &Connection,
    msg_id: message::Id,
    index: usize,
) -> Result<Vec<u8>, StoreError> {
    conn.query_row(
        "SELECT data FROM attachment_data WHERE msg_id = ?1 AND idx = ?2",
        params![msg_id.0 as i64, index as i64],
        |row| row.get(0),
    )
    .optional()
    .map_err(|e| StoreError::Database(format!("read_attachment: {e}")))?
    .ok_or_else(|| StoreError::Logic(format!("attachment {index} for {msg_id} not found")))
}

fn do_list_for_user(
    conn: &Connection,
    call: &str,
    since_id: message::Id,
    limit: usize,
) -> Result<Vec<message::Header>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT * FROM message_headers \
             WHERE to_call = ?1 AND msg_type = 'P' AND killed = 0 AND id > ?2 \
             ORDER BY id ASC LIMIT ?3",
        )
        .map_err(|e| StoreError::Database(format!("list_for_user prepare: {e}")))?;

    let rows = stmt
        .query_map(params![call, since_id.0 as i64, limit as i64], row_to_header)
        .map_err(|e| StoreError::Database(format!("list_for_user query: {e}")))?;

    Ok(rows.filter_map(Result::ok).collect())
}

fn do_list_bulletins(
    conn: &Connection,
    category: &str,
    since_id: message::Id,
    limit: usize,
) -> Result<Vec<message::Header>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT * FROM message_headers \
             WHERE to_call = ?1 AND msg_type = 'B' AND killed = 0 AND id > ?2 \
             ORDER BY id ASC LIMIT ?3",
        )
        .map_err(|e| StoreError::Database(format!("list_bulletins prepare: {e}")))?;

    let rows = stmt
        .query_map(params![category, since_id.0 as i64, limit as i64], row_to_header)
        .map_err(|e| StoreError::Database(format!("list_bulletins query: {e}")))?;

    Ok(rows.filter_map(Result::ok).collect())
}

fn do_list_all(
    conn: &Connection,
    since_id: message::Id,
    limit: usize,
) -> Result<Vec<message::Header>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT * FROM message_headers \
             WHERE killed = 0 AND id > ?1 ORDER BY id ASC LIMIT ?2",
        )
        .map_err(|e| StoreError::Database(format!("list_all prepare: {e}")))?;

    let rows = stmt
        .query_map(params![since_id.0 as i64, limit as i64], row_to_header)
        .map_err(|e| StoreError::Database(format!("list_all query: {e}")))?;

    Ok(rows.filter_map(Result::ok).collect())
}

fn do_count_new_for(conn: &Connection, call: &str) -> Result<usize, StoreError> {
    conn.query_row(
        "SELECT COUNT(*) FROM message_headers \
         WHERE to_call = ?1 AND msg_type = 'P' AND read = 0 AND killed = 0",
        params![call],
        |row| row.get::<_, i64>(0),
    )
    .map(|n| n as usize)
    .map_err(|e| StoreError::Database(format!("count_new_for: {e}")))
}

fn do_has_bid(conn: &Connection, bid: &str) -> Result<bool, StoreError> {
    conn.query_row("SELECT 1 FROM msg_bids WHERE bid = ?1", params![bid], |_| Ok(()))
        .optional()
        .map(|opt| opt.is_some())
        .map_err(|e| StoreError::Database(format!("has_bid: {e}")))
}

fn do_message_count(conn: &Connection) -> Result<usize, StoreError> {
    conn.query_row("SELECT COUNT(*) FROM message_headers WHERE killed = 0", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|n| n as usize)
    .map_err(|e| StoreError::Database(format!("message_count: {e}")))
}

// -- Send queue operations ---------------------------------------------------

fn do_enqueue_for_remotes(
    conn: &Connection,
    msg_id: message::Id,
    remotes: &[station::Id],
) -> Result<(), StoreError> {
    let tx =
        conn.unchecked_transaction().map_err(|e| StoreError::Database(format!("begin: {e}")))?;
    let now = now_iso8601();
    for remote in remotes {
        tx.execute(
            "INSERT OR IGNORE INTO send_queue (remote_id, msg_id, created) \
             VALUES (?1, ?2, ?3)",
            params![remote.to_string(), msg_id.0 as i64, now],
        )
        .map_err(|e| StoreError::Database(format!("enqueue({msg_id}, {remote}): {e}")))?;
    }
    tx.commit().map_err(|e| StoreError::Database(format!("commit: {e}")))?;
    Ok(())
}

fn do_confirm_sent(
    conn: &Connection,
    msg_id: message::Id,
    remote: &station::Id,
) -> Result<(), StoreError> {
    let tx =
        conn.unchecked_transaction().map_err(|e| StoreError::Database(format!("begin: {e}")))?;

    tx.execute(
        "DELETE FROM send_queue WHERE remote_id = ?1 AND msg_id = ?2",
        params![remote.to_string(), msg_id.0 as i64],
    )
    .map_err(|e| StoreError::Database(format!("delete queue entry: {e}")))?;

    let remaining: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM send_queue WHERE msg_id = ?1",
            params![msg_id.0 as i64],
            |row| row.get(0),
        )
        .map_err(|e| StoreError::Database(format!("count remaining: {e}")))?;

    if remaining == 0 {
        let now = now_iso8601();
        tx.execute(
            "UPDATE message_headers SET forwarded_at = ?1 \
             WHERE id = ?2 AND forwarded_at IS NULL AND killed = 0 AND delivered = 0",
            params![now, msg_id.0 as i64],
        )
        .map_err(|e| StoreError::Database(format!("set forwarded_at: {e}")))?;
    }

    tx.commit().map_err(|e| StoreError::Database(format!("commit: {e}")))?;
    Ok(())
}

fn do_pending_for_remote(
    conn: &Connection,
    remote: &station::Id,
) -> Result<Vec<message::Id>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT sq.msg_id FROM send_queue sq \
             JOIN message_headers mh ON sq.msg_id = mh.id \
             WHERE sq.remote_id = ?1 \
               AND mh.killed = 0 \
               AND mh.held = 0 \
               AND mh.delivered = 0",
        )
        .map_err(|e| StoreError::Database(format!("pending_for_remote prepare: {e}")))?;

    let rows = stmt
        .query_map(params![remote.to_string()], |row| {
            let id: i64 = row.get(0)?;
            Ok(message::Id(id as u32))
        })
        .map_err(|e| StoreError::Database(format!("pending_for_remote query: {e}")))?;

    Ok(rows.filter_map(Result::ok).collect())
}

fn do_all_headers(conn: &Connection) -> Result<Vec<message::Header>, StoreError> {
    let mut stmt = conn
        .prepare("SELECT * FROM message_headers ORDER BY id ASC")
        .map_err(|e| StoreError::Database(format!("all_headers prepare: {e}")))?;

    let rows = stmt
        .query_map([], row_to_header)
        .map_err(|e| StoreError::Database(format!("all_headers query: {e}")))?;

    Ok(rows.filter_map(Result::ok).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::message;

    fn test_store() -> Handle {
        Handle::open(Path::new(":memory:")).unwrap()
    }

    fn make_header(to: &str, mt: message::Type) -> message::Header {
        message::Header {
            id: message::Id(0),
            msg_type: mt,
            from: "N7LEM".into(),
            to: to.into(),
            at: String::new(),
            bid: String::new(),
            subject: "Test".into(),
            body_length: 0,
            created: Timestamp::from_second(1_700_000_000).unwrap(),
            read_at: None,
            forwarded_at: None,
            attachments: Vec::new(),
            read: false,
            killed: false,
            held: false,
            delivered: false,
        }
    }

    #[test]
    fn new_message_all_attrs_false() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(!h.read);
        assert!(!h.killed);
        assert!(!h.held);
        assert!(!h.delivered);
        assert!(h.forwarded_at.is_none());
        assert_eq!(h.status(), message::Status::New);
    }

    #[test]
    fn a_second_message_with_the_same_bid_is_refused_and_nothing_is_written() {
        let store = test_store();
        let mut header = make_header("WX", message::Type::Bulletin);
        header.bid = "1_N7LEM".into();
        let first = store.create_message(header.clone(), "first").unwrap();

        let err = store.create_message(header, "second").unwrap_err();

        assert_eq!(err.to_string(), "duplicate BID: 1_N7LEM");
        assert!(matches!(err, StoreError::DuplicateBid(bid) if bid == "1_N7LEM"));
        assert_eq!(store.message_count().unwrap(), 1);
        let mut again = make_header("WX", message::Type::Bulletin);
        again.bid = "2_N7LEM".into();
        assert_eq!(store.create_message(again, "third").unwrap(), message::Id(first.0 + 1));
    }

    #[test]
    fn mark_read_sets_read() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        store.mark_read(id).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.read);
        assert!(h.read_at.is_some());
        assert_eq!(h.status(), message::Status::Read);
    }

    #[test]
    fn mark_delivered_sets_delivered() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Traffic), "nts").unwrap();
        store.mark_delivered(id).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.delivered);
        assert_eq!(h.status(), message::Status::Delivered);
    }

    #[test]
    fn kill_sets_killed() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        store.kill_message(id, "N7LEM", false).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.killed);
        assert_eq!(h.status(), message::Status::Killed);
    }

    #[test]
    fn unkill_clears_killed() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        store.kill_message(id, "N7LEM", false).unwrap();
        assert!(store.get_header(id).unwrap().unwrap().killed);
        store.unkill_message(id).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(!h.killed);
        assert_eq!(h.status(), message::Status::New);
    }

    #[test]
    fn hold_and_unhold() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        store.hold_message(id).unwrap();
        assert!(store.get_header(id).unwrap().unwrap().held);
        assert_eq!(store.get_header(id).unwrap().unwrap().status(), message::Status::Held);
        store.unhold_message(id).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(!h.held);
    }

    #[test]
    fn unhold_preserves_read() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        store.mark_read(id).unwrap();
        store.hold_message(id).unwrap();
        store.unhold_message(id).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.read, "read should be preserved through hold/unhold");
        assert_eq!(h.status(), message::Status::Read);
    }

    #[test]
    fn confirm_sent_sets_forwarded_at() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r.clone()]).unwrap();
        store.confirm_sent(id, &r).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.forwarded_at.is_some());
        assert_eq!(h.status(), message::Status::Forwarded);
    }

    #[test]
    fn read_and_forwarded_both_tracked() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r.clone()]).unwrap();
        store.mark_read(id).unwrap();
        store.confirm_sent(id, &r).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.read);
        assert!(h.forwarded_at.is_some());
        // Forwarded has higher priority than Read.
        assert_eq!(h.status(), message::Status::Forwarded);
    }

    #[test]
    fn killed_message_excluded_from_lists() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        store.kill_message(id, "N7LEM", false).unwrap();
        let list = store.list_for_user("VK2DOT", message::Id(0), 100).unwrap();
        assert!(list.is_empty());
        assert_eq!(store.message_count().unwrap(), 0);
    }

    #[test]
    fn count_new_for_uses_read_flag() {
        let store = test_store();
        let id1 =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "a").unwrap();
        let _id2 =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "b").unwrap();
        assert_eq!(store.count_new_for("VK2DOT").unwrap(), 2);
        store.mark_read(id1).unwrap();
        assert_eq!(store.count_new_for("VK2DOT").unwrap(), 1);
    }

    #[test]
    fn corrupt_msg_type_returns_error() {
        // Use a file-backed store so we can corrupt via a second connection.
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.db");
        let store = Handle::open(&db_path).unwrap();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();

        // Corrupt via a second connection.
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE message_headers SET msg_type = 'Z' WHERE id = ?1",
            params![id.0 as i64],
        )
        .unwrap();

        // get_header should return an error for corrupt data.
        assert!(store.get_header(id).is_err());
    }

    #[test]
    fn purge_killed_removes_messages() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        store.kill_message(id, "N7LEM", false).unwrap();
        let purged = store.purge_killed().unwrap();
        assert_eq!(purged, vec![id]);
        // Message is gone entirely.
        assert!(store.get_header(id).unwrap().is_none());
    }

    #[test]
    fn kill_unauthorized_fails() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let result = store.kill_message(id, "NOBODY", false);
        assert!(result.is_err());
        assert!(!store.get_header(id).unwrap().unwrap().killed);
    }

    #[test]
    fn kill_by_sender_succeeds() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        store.kill_message(id, "N7LEM", false).unwrap();
        assert!(store.get_header(id).unwrap().unwrap().killed);
    }

    #[test]
    fn kill_by_sysop_succeeds() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        store.kill_message(id, "SYSOP", true).unwrap();
        assert!(store.get_header(id).unwrap().unwrap().killed);
    }

    // -- Send queue tests ---------------------------------------------------

    fn remote(call: &str) -> station::Id {
        station::Id::parse(call).unwrap()
    }

    #[test]
    fn enqueue_and_pending() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        let r2 = remote("VK2DOT");
        store.enqueue_for_remotes(id, vec![r1.clone(), r2.clone()]).unwrap();
        let p1 = store.pending_for_remote(&r1).unwrap();
        let p2 = store.pending_for_remote(&r2).unwrap();
        assert_eq!(p1, vec![id]);
        assert_eq!(p2, vec![id]);
    }

    #[test]
    fn confirm_sent_last_sets_forwarded_at() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        let r2 = remote("VK2DOT");
        store.enqueue_for_remotes(id, vec![r1.clone(), r2.clone()]).unwrap();

        store.confirm_sent(id, &r1).unwrap();
        // Still has one pending — forwarded_at should be NULL.
        assert!(store.get_header(id).unwrap().unwrap().forwarded_at.is_none());

        store.confirm_sent(id, &r2).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.forwarded_at.is_some(), "forwarded_at should be set after all confirmed");
    }

    #[test]
    fn confirm_sent_not_last_keeps_null() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        let r2 = remote("VK2DOT");
        store.enqueue_for_remotes(id, vec![r1.clone(), r2.clone()]).unwrap();

        store.confirm_sent(id, &r1).unwrap();
        assert!(store.get_header(id).unwrap().unwrap().forwarded_at.is_none());
    }

    #[test]
    fn confirm_sent_killed_no_forwarded_at() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();

        store.kill_message(id, "N7LEM", false).unwrap();
        store.confirm_sent(id, &r1).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.forwarded_at.is_none(), "killed messages should not get forwarded_at");
    }

    #[test]
    fn confirm_sent_delivered_no_forwarded_at() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Traffic), "nts").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();

        store.mark_delivered(id).unwrap();
        store.confirm_sent(id, &r1).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.forwarded_at.is_none(), "delivered messages should not get forwarded_at");
    }

    #[test]
    fn pending_excludes_killed() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();
        assert_eq!(store.pending_for_remote(&r1).unwrap().len(), 1);

        store.kill_message(id, "N7LEM", false).unwrap();
        assert!(store.pending_for_remote(&r1).unwrap().is_empty());
    }

    #[test]
    fn pending_excludes_held() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();
        assert_eq!(store.pending_for_remote(&r1).unwrap().len(), 1);

        store.hold_message(id).unwrap();
        assert!(store.pending_for_remote(&r1).unwrap().is_empty());
    }

    #[test]
    fn pending_excludes_delivered() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Traffic), "nts").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();
        assert_eq!(store.pending_for_remote(&r1).unwrap().len(), 1);

        store.mark_delivered(id).unwrap();
        assert!(store.pending_for_remote(&r1).unwrap().is_empty());
    }

    #[test]
    fn unkill_restores_pending() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();

        store.kill_message(id, "N7LEM", false).unwrap();
        assert!(store.pending_for_remote(&r1).unwrap().is_empty());

        store.unkill_message(id).unwrap();
        assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);
    }

    #[test]
    fn unhold_restores_pending() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();

        store.hold_message(id).unwrap();
        assert!(store.pending_for_remote(&r1).unwrap().is_empty());

        store.unhold_message(id).unwrap();
        assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);
    }

    #[test]
    fn confirm_sent_idempotent() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();

        store.confirm_sent(id, &r1).unwrap();
        // Second confirm should not panic or error.
        store.confirm_sent(id, &r1).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.forwarded_at.is_some());
    }

    #[test]
    fn read_does_not_affect_queue() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        let r2 = remote("VK2DOT");
        store.enqueue_for_remotes(id, vec![r1.clone(), r2.clone()]).unwrap();

        store.mark_read(id).unwrap();

        assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);
        assert_eq!(store.pending_for_remote(&r2).unwrap(), vec![id]);
    }

    #[test]
    fn record_delivery_attempt_sets_timestamp() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();

        store.record_delivery_attempt(id, &r1).unwrap();

        // Verify via a file-backed store and second connection to inspect
        // the raw column value, or just confirm the entry is still pending.
        assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);
    }

    #[test]
    fn purge_deletes_queue_entries() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();

        store.kill_message(id, "N7LEM", false).unwrap();
        let purged = store.purge_killed().unwrap();
        assert_eq!(purged, vec![id]);

        // Message is gone entirely — no pending entries either.
        assert!(store.pending_for_remote(&r1).unwrap().is_empty());
        assert!(store.get_header(id).unwrap().is_none());
    }

    /// The D command marks a message as delivered (NTS traffic delivery
    /// confirmation).  Verify the full cycle: create → mark_delivered →
    /// delivered = true and status = Delivered.
    #[test]
    fn d_command_marks_delivered() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Traffic), "nts").unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(!h.delivered);
        assert_eq!(h.status(), message::Status::New);

        store.mark_delivered(id).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.delivered);
        assert_eq!(h.status(), message::Status::Delivered);
        // Read state is independent — should still be false.
        assert!(!h.read);
    }

    /// Verify that send_queue `created` column is a valid ISO8601 string.
    #[test]
    fn created_is_iso8601() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.db");
        let store = Handle::open(&db_path).unwrap();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();

        let conn = Connection::open(&db_path).unwrap();
        let created: String = conn
            .query_row(
                "SELECT created FROM send_queue WHERE remote_id = ?1 AND msg_id = ?2",
                params![r1.to_string(), id.0 as i64],
                |row| row.get(0),
            )
            .unwrap();

        // ISO8601 format: YYYY-MM-DDTHH:MM:SS...
        assert!(created.contains('T'), "should contain 'T' separator: {created}");
        assert!(created.len() >= 19, "should be at least YYYY-MM-DDTHH:MM:SS: {created}");
        assert!(
            created.chars().next().unwrap().is_ascii_digit(),
            "should start with digit: {created}"
        );
    }

    /// Full lifecycle: create → route to 2 remotes → confirm both →
    /// forwarded_at set → verify all attributes independent.
    #[test]
    fn full_lifecycle() {
        let store = test_store();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        let r2 = remote("VK3XYZ");

        // Enqueue for two remotes.
        store.enqueue_for_remotes(id, vec![r1.clone(), r2.clone()]).unwrap();
        assert_eq!(store.pending_for_remote(&r1).unwrap(), vec![id]);
        assert_eq!(store.pending_for_remote(&r2).unwrap(), vec![id]);

        // Mark read (independent of queue).
        store.mark_read(id).unwrap();
        assert!(store.get_header(id).unwrap().unwrap().read);
        assert_eq!(
            store.pending_for_remote(&r1).unwrap(),
            vec![id],
            "read should not affect queue"
        );

        // Confirm first remote — forwarded_at still NULL.
        store.confirm_sent(id, &r1).unwrap();
        assert!(store.get_header(id).unwrap().unwrap().forwarded_at.is_none());
        assert!(store.pending_for_remote(&r1).unwrap().is_empty());
        assert_eq!(store.pending_for_remote(&r2).unwrap(), vec![id]);

        // Confirm second remote — forwarded_at now set.
        store.confirm_sent(id, &r2).unwrap();
        let h = store.get_header(id).unwrap().unwrap();
        assert!(h.forwarded_at.is_some());
        assert!(h.read, "read should still be true");
        assert!(!h.killed);
        assert!(!h.held);
        assert!(!h.delivered);
        assert_eq!(h.status(), message::Status::Forwarded);
    }

    #[test]
    fn record_delivery_attempt_with_file_db() {
        // Use a file-backed store to inspect send_queue columns directly.
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.db");
        let store = Handle::open(&db_path).unwrap();
        let id =
            store.create_message(make_header("VK2DOT", message::Type::Personal), "hello").unwrap();
        let r1 = remote("W1AW");
        store.enqueue_for_remotes(id, vec![r1.clone()]).unwrap();

        // Verify created is ISO8601.
        let conn = Connection::open(&db_path).unwrap();
        let created: String = conn
            .query_row(
                "SELECT created FROM send_queue WHERE remote_id = ?1 AND msg_id = ?2",
                params![r1.to_string(), id.0 as i64],
                |row| row.get(0),
            )
            .unwrap();
        assert!(created.contains('T'), "created should be ISO8601: {created}");

        // last_delivery_attempt should be NULL initially.
        let attempt: Option<String> = conn
            .query_row(
                "SELECT last_delivery_attempt FROM send_queue \
                 WHERE remote_id = ?1 AND msg_id = ?2",
                params![r1.to_string(), id.0 as i64],
                |row| row.get(0),
            )
            .unwrap();
        assert!(attempt.is_none());

        // Record attempt and verify timestamp is set.
        store.record_delivery_attempt(id, &r1).unwrap();
        let attempt: Option<String> = conn
            .query_row(
                "SELECT last_delivery_attempt FROM send_queue \
                 WHERE remote_id = ?1 AND msg_id = ?2",
                params![r1.to_string(), id.0 as i64],
                |row| row.get(0),
            )
            .unwrap();
        assert!(attempt.is_some());
        assert!(attempt.unwrap().contains('T'), "attempt should be ISO8601");
    }
}
