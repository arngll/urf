// SPDX-License-Identifier: MIT
// Portions ported from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! SQLite-backed White Pages store.
//!
//! Uses [`DbActor`](crate::store::actor::DbActor) to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.

use std::path::Path;

use crate::types::wp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::store::error::StoreError;

use crate::store::actor::DbActor;
use crate::store::schema;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    HomeBbs,
    Zip,
}

/// Abstract interface for the White Pages database.
///
/// Tracks station information (home BBS, QTH, name, ZIP) with dual-copy
/// semantics and authority-based update rules.
pub trait Store: Send + Sync {
    /// Apply an update to the WP record for `call`.
    ///
    /// Returns `true` if the update was accepted, `false` if rejected.
    fn update(
        &self,
        call: &str,
        wp_type: wp::Type,
        info: &wp::UpdateInfo,
        timestamp: u64,
    ) -> Result<bool, StoreError>;

    /// Increment the seen counter and update last-seen timestamp.
    fn bump_seen(&self, call: &str, timestamp: u64) -> Result<(), StoreError>;

    /// Reset the changed flag on all records.
    fn clear_changed(&self) -> Result<(), StoreError>;

    /// Promote secondary records to primary after stability threshold.
    fn housekeeping(&self, now: u64) -> Result<(), StoreError>;

    /// Look up the WP record for a callsign.
    fn lookup(&self, call: &str) -> Result<Option<wp::Record>, StoreError>;

    /// Look up the home BBS for a callsign.
    fn lookup_homebbs(&self, call: &str) -> Result<Option<String>, StoreError>;

    /// Return the total number of stored records.
    fn record_count(&self) -> Result<usize, StoreError>;

    fn by_field(&self, field: Field, value: &str) -> Result<Vec<wp::Record>, StoreError>;

    /// Return all stored records.
    fn all_records(&self) -> Result<Vec<wp::Record>, StoreError>;

    /// Return only records with the changed flag set.
    fn changed_records(&self) -> Result<Vec<wp::Record>, StoreError>;

    /// Whether the WP subsystem is enabled.
    fn enabled(&self) -> Result<bool, StoreError>;

    /// Generate a WP broadcast message from changed records.
    fn create_wp_broadcast(
        &self,
        max_age_secs: u64,
        now: u64,
    ) -> Result<Option<String>, StoreError>;
}

/// Handle to the SQLite WP store.
#[derive(Clone)]
pub struct Handle {
    db: DbActor,
    enabled: bool,
}

impl Handle {
    /// Open a WP store backed by SQLite at `path`.
    pub fn open(path: &Path, enabled: bool) -> Result<Self, StoreError> {
        let db = DbActor::open(path, schema::WP_SCHEMA, "wp-store")?;
        Ok(Self { db, enabled })
    }
}

impl Store for Handle {
    fn update(
        &self,
        call: &str,
        wp_type: wp::Type,
        info: &wp::UpdateInfo,
        timestamp: u64,
    ) -> Result<bool, StoreError> {
        let call = call.to_string();
        let info = info.clone();
        self.db.call(move |conn| do_update(conn, &call, wp_type, &info, timestamp))?
    }

    fn bump_seen(&self, call: &str, timestamp: u64) -> Result<(), StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            conn.execute(
                "UPDATE wp_records SET seen_count = seen_count + 1, last_seen = ?1 \
                 WHERE callsign = ?2",
                params![timestamp as i64, call],
            )
            .map(|_| ())
            .map_err(|e| StoreError::Database(format!("bump_seen({call}): {e}")))
        })?
    }

    fn clear_changed(&self) -> Result<(), StoreError> {
        self.db.call(|conn| {
            conn.execute("UPDATE wp_records SET changed = 0", [])
                .map(|_| ())
                .map_err(|e| StoreError::Database(format!("clear_changed: {e}")))
        })?
    }

    fn housekeeping(&self, _now: u64) -> Result<(), StoreError> {
        // WP promotion logic deferred to full implementation.
        Ok(())
    }

    fn lookup(&self, call: &str) -> Result<Option<wp::Record>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| do_lookup(conn, &call))?
    }

    fn lookup_homebbs(&self, call: &str) -> Result<Option<String>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            conn.query_row(
                "SELECT first_homebbs FROM wp_records WHERE callsign = ?1",
                params![call],
                |row| row.get(0),
            )
            .optional()
            .map(|opt| opt.filter(|hb: &String| !hb.is_empty()))
            .map_err(|e| StoreError::Database(format!("wp lookup_homebbs: {e}")))
        })?
    }

    fn by_field(&self, field: Field, value: &str) -> Result<Vec<wp::Record>, StoreError> {
        let value = value.to_string();
        self.db.call(move |conn| do_by_field(conn, field, &value))?
    }

    fn record_count(&self) -> Result<usize, StoreError> {
        self.db.call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM wp_records", [], |row| row.get::<_, i64>(0))
                .map(|n| n as usize)
                .map_err(|e| StoreError::Database(format!("wp record_count: {e}")))
        })?
    }

    fn all_records(&self) -> Result<Vec<wp::Record>, StoreError> {
        self.db.call(do_all_records)?
    }

    fn changed_records(&self) -> Result<Vec<wp::Record>, StoreError> {
        self.db.call(do_changed_records)?
    }

    fn enabled(&self) -> Result<bool, StoreError> {
        Ok(self.enabled)
    }

    fn create_wp_broadcast(
        &self,
        _max_age_secs: u64,
        _now: u64,
    ) -> Result<Option<String>, StoreError> {
        // WP broadcast generation deferred to full implementation.
        Ok(None)
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

fn wp_type_to_str(t: wp::Type) -> &'static str {
    match t {
        wp::Type::Guessed => "G",
        wp::Type::Inferred => "I",
        wp::Type::User => "U",
    }
}

fn str_to_wp_type(s: &str) -> wp::Type {
    match s {
        "U" => wp::Type::User,
        "I" => wp::Type::Inferred,
        _ => wp::Type::Guessed,
    }
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<wp::Record> {
    let wp_type_str: String = row.get("wp_type")?;
    Ok(wp::Record {
        callsign: row.get("callsign")?,
        name: row.get("name")?,
        wp_type: str_to_wp_type(&wp_type_str),
        changed: row.get::<_, i64>("changed")? != 0,
        seen_count: row.get::<_, i64>("seen_count")? as u16,
        last_modified: row.get::<_, i64>("last_modified")? as u64,
        last_seen: row.get::<_, i64>("last_seen")? as u64,
        first_homebbs: row.get("first_homebbs")?,
        second_homebbs: row.get("second_homebbs")?,
        first_zip: row.get("first_zip")?,
        second_zip: row.get("second_zip")?,
        first_qth: row.get("first_qth")?,
        second_qth: row.get("second_qth")?,
    })
}

fn do_lookup(conn: &Connection, call: &str) -> Result<Option<wp::Record>, StoreError> {
    conn.query_row("SELECT * FROM wp_records WHERE callsign = ?1", params![call], row_to_record)
        .optional()
        .map_err(|e| StoreError::Database(format!("wp lookup({call}): {e}")))
}

fn do_by_field(
    conn: &Connection,
    field: Field,
    value: &str,
) -> Result<Vec<wp::Record>, StoreError> {
    let column = match field {
        Field::HomeBbs => "first_homebbs",
        Field::Zip => "first_zip",
    };
    let sql = format!(
        "SELECT * FROM wp_records \
         WHERE {column} = ?1 COLLATE NOCASE OR {column} LIKE ?2 COLLATE NOCASE \
         ORDER BY callsign ASC"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| StoreError::Database(format!("wp by_field prepare: {e}")))?;
    let ends_with = format!("%.{value}");
    let rows = stmt
        .query_map(params![value, ends_with], row_to_record)
        .map_err(|e| StoreError::Database(format!("wp by_field query: {e}")))?;
    Ok(rows.filter_map(Result::ok).collect())
}

fn do_all_records(conn: &Connection) -> Result<Vec<wp::Record>, StoreError> {
    let mut stmt = conn
        .prepare("SELECT * FROM wp_records ORDER BY callsign ASC")
        .map_err(|e| StoreError::Database(format!("wp all_records prepare: {e}")))?;
    let rows = stmt
        .query_map([], row_to_record)
        .map_err(|e| StoreError::Database(format!("wp all_records query: {e}")))?;
    Ok(rows.filter_map(Result::ok).collect())
}

fn do_changed_records(conn: &Connection) -> Result<Vec<wp::Record>, StoreError> {
    let mut stmt = conn
        .prepare("SELECT * FROM wp_records WHERE changed != 0 ORDER BY callsign ASC")
        .map_err(|e| StoreError::Database(format!("wp changed_records prepare: {e}")))?;
    let rows = stmt
        .query_map([], row_to_record)
        .map_err(|e| StoreError::Database(format!("wp changed_records query: {e}")))?;
    Ok(rows.filter_map(Result::ok).collect())
}

fn do_update(
    conn: &Connection,
    call: &str,
    wp_type: wp::Type,
    info: &wp::UpdateInfo,
    timestamp: u64,
) -> Result<bool, StoreError> {
    let existing = do_lookup(conn, call)?;

    if let Some(ref rec) = existing
        && rec.wp_type > wp_type
    {
        return Ok(false);
    }

    let homebbs = info.homebbs.as_deref().unwrap_or("");
    let name = info.name.as_deref().unwrap_or("");
    let qth = info.qth.as_deref().unwrap_or("");
    let zip = info.zip.as_deref().unwrap_or("");

    if existing.is_some() {
        let set_clause = if wp_type == wp::Type::User {
            "name = ?2, wp_type = ?3, changed = 1, last_modified = ?4, \
             first_homebbs = ?5, first_zip = ?6, first_qth = ?7"
        } else {
            "name = ?2, wp_type = ?3, changed = 1, last_modified = ?4, \
             second_homebbs = ?5, second_zip = ?6, second_qth = ?7"
        };
        let sql = format!("UPDATE wp_records SET {set_clause} WHERE callsign = ?1");
        conn.execute(
            &sql,
            params![call, name, wp_type_to_str(wp_type), timestamp as i64, homebbs, zip, qth],
        )
        .map_err(|e| StoreError::Database(format!("wp update({call}): {e}")))?;
    } else {
        let (first_hb, second_hb) =
            if wp_type == wp::Type::User { (homebbs, "") } else { ("", homebbs) };
        let (first_zip, second_zip) = if wp_type == wp::Type::User { (zip, "") } else { ("", zip) };
        let (first_qth, second_qth) = if wp_type == wp::Type::User { (qth, "") } else { ("", qth) };
        conn.execute(
            "INSERT INTO wp_records (callsign, name, wp_type, changed, seen_count, \
             last_modified, last_seen, first_homebbs, second_homebbs, \
             first_zip, second_zip, first_qth, second_qth) \
             VALUES (?1, ?2, ?3, 1, 1, ?4, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                call,
                name,
                wp_type_to_str(wp_type),
                timestamp as i64,
                first_hb,
                second_hb,
                first_zip,
                second_zip,
                first_qth,
                second_qth,
            ],
        )
        .map_err(|e| StoreError::Database(format!("wp insert({call}): {e}")))?;
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::wp;

    fn open_store() -> Handle {
        Handle::open(Path::new(":memory:"), true).unwrap()
    }

    fn user_info(name: &str, homebbs: &str, qth: &str, zip: &str) -> wp::UpdateInfo {
        wp::UpdateInfo {
            name: Some(name.to_string()),
            homebbs: Some(homebbs.to_string()),
            qth: Some(qth.to_string()),
            zip: Some(zip.to_string()),
        }
    }

    // ── basic CRUD ───────────────────────────────────────────

    #[test]
    fn empty_store() {
        let store = open_store();
        assert_eq!(store.record_count().unwrap(), 0);
        assert!(store.lookup("N7LEM").unwrap().is_none());
    }

    #[test]
    fn insert_and_lookup() {
        let store = open_store();
        let info = user_info("Dan", "W1AW", "CT", "06117");
        store.update("N7LEM", wp::Type::User, &info, 1_700_000_000).unwrap();

        let rec = store.lookup("N7LEM").unwrap().unwrap();
        assert_eq!(rec.callsign, "N7LEM");
        assert_eq!(rec.name, "Dan");
        assert_eq!(rec.wp_type, wp::Type::User);
        assert!(rec.changed);
    }

    #[test]
    fn record_count_after_inserts() {
        let store = open_store();
        store.update("N7LEM", wp::Type::User, &user_info("Dan", "W1AW", "", ""), 1000).unwrap();
        store.update("W1AW", wp::Type::User, &user_info("ARRL", "W1AW", "", ""), 1001).unwrap();
        assert_eq!(store.record_count().unwrap(), 2);
    }

    // ── dual-copy semantics ──────────────────────────────────

    #[test]
    fn user_update_writes_first_copy() {
        let store = open_store();
        let info = user_info("Dan", "W1AW", "CT", "06117");
        store.update("N7LEM", wp::Type::User, &info, 1000).unwrap();

        let rec = store.lookup("N7LEM").unwrap().unwrap();
        assert_eq!(rec.first_homebbs, "W1AW");
        assert_eq!(rec.first_qth, "CT");
        assert_eq!(rec.first_zip, "06117");
        // Secondary should be empty for User inserts.
        assert!(rec.second_homebbs.is_empty());
    }

    #[test]
    fn inferred_update_writes_second_copy() {
        let store = open_store();
        let info = user_info("Dan", "VK2DOT", "NSW", "2000");
        store.update("N7LEM", wp::Type::Inferred, &info, 1000).unwrap();

        let rec = store.lookup("N7LEM").unwrap().unwrap();
        // Inferred goes to secondary.
        assert_eq!(rec.second_homebbs, "VK2DOT");
        assert_eq!(rec.second_qth, "NSW");
        // Primary should be empty for Inferred inserts.
        assert!(rec.first_homebbs.is_empty());
    }

    #[test]
    fn guessed_update_writes_second_copy() {
        let store = open_store();
        let info = user_info("", "VK2DOT", "", "");
        store.update("N7LEM", wp::Type::Guessed, &info, 1000).unwrap();

        let rec = store.lookup("N7LEM").unwrap().unwrap();
        assert_eq!(rec.second_homebbs, "VK2DOT");
        assert!(rec.first_homebbs.is_empty());
    }

    // ── authority rejection ──────────────────────────────────

    #[test]
    fn lower_authority_rejected_on_existing() {
        let store = open_store();
        // Set User-level record.
        store.update("N7LEM", wp::Type::User, &user_info("Dan", "W1AW", "", ""), 1000).unwrap();

        // Try to overwrite with Inferred — should be rejected.
        let accepted = store
            .update("N7LEM", wp::Type::Inferred, &user_info("X", "VK2DOT", "", ""), 2000)
            .unwrap();
        assert!(!accepted);

        // Original record unchanged.
        let rec = store.lookup("N7LEM").unwrap().unwrap();
        assert_eq!(rec.name, "Dan");
        assert_eq!(rec.wp_type, wp::Type::User);
    }

    #[test]
    fn same_authority_accepted() {
        let store = open_store();
        store.update("N7LEM", wp::Type::User, &user_info("Dan", "W1AW", "", ""), 1000).unwrap();
        let accepted = store
            .update("N7LEM", wp::Type::User, &user_info("Daniel", "W1AW", "", ""), 2000)
            .unwrap();
        assert!(accepted);

        let rec = store.lookup("N7LEM").unwrap().unwrap();
        assert_eq!(rec.name, "Daniel");
    }

    #[test]
    fn higher_authority_accepted() {
        let store = open_store();
        store.update("N7LEM", wp::Type::Guessed, &user_info("", "VK2DOT", "", ""), 1000).unwrap();
        let accepted =
            store.update("N7LEM", wp::Type::User, &user_info("Dan", "W1AW", "", ""), 2000).unwrap();
        assert!(accepted);

        let rec = store.lookup("N7LEM").unwrap().unwrap();
        assert_eq!(rec.wp_type, wp::Type::User);
        assert_eq!(rec.first_homebbs, "W1AW");
    }

    // ── bump_seen ────────────────────────────────────────────

    #[test]
    fn bump_seen_increments_counter() {
        let store = open_store();
        store.update("N7LEM", wp::Type::Guessed, &wp::UpdateInfo::default(), 1000).unwrap();
        store.bump_seen("N7LEM", 2000).unwrap();
        store.bump_seen("N7LEM", 3000).unwrap();

        let rec = store.lookup("N7LEM").unwrap().unwrap();
        // Initial insert sets seen_count=1, then two bumps = 3.
        assert_eq!(rec.seen_count, 3);
        assert_eq!(rec.last_seen, 3000);
    }

    // ── changed_records / clear_changed ──────────────────────

    #[test]
    fn new_records_are_changed() {
        let store = open_store();
        store.update("N7LEM", wp::Type::User, &user_info("Dan", "", "", ""), 1000).unwrap();
        let changed = store.changed_records().unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].callsign, "N7LEM");
    }

    #[test]
    fn clear_changed_resets_flag() {
        let store = open_store();
        store.update("N7LEM", wp::Type::User, &user_info("Dan", "", "", ""), 1000).unwrap();
        store.clear_changed().unwrap();
        let changed = store.changed_records().unwrap();
        assert!(changed.is_empty());
    }

    // ── lookup_homebbs ───────────────────────────────────────

    #[test]
    fn lookup_homebbs_returns_first() {
        let store = open_store();
        store.update("N7LEM", wp::Type::User, &user_info("Dan", "W1AW", "", ""), 1000).unwrap();
        assert_eq!(store.lookup_homebbs("N7LEM").unwrap(), Some("W1AW".into()));
    }

    #[test]
    fn lookup_homebbs_empty_returns_none() {
        let store = open_store();
        // Inferred update — first_homebbs is empty.
        store.update("N7LEM", wp::Type::Inferred, &user_info("", "VK2DOT", "", ""), 1000).unwrap();
        assert!(store.lookup_homebbs("N7LEM").unwrap().is_none());
    }

    #[test]
    fn lookup_homebbs_unknown_call() {
        let store = open_store();
        assert!(store.lookup_homebbs("NOBODY").unwrap().is_none());
    }

    // ── all_records ──────────────────────────────────────────

    #[test]
    fn all_records_sorted_by_callsign() {
        let store = open_store();
        store.update("W1AW", wp::Type::User, &wp::UpdateInfo::default(), 1000).unwrap();
        store.update("N7LEM", wp::Type::User, &wp::UpdateInfo::default(), 1001).unwrap();
        let all = store.all_records().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].callsign, "N7LEM");
        assert_eq!(all[1].callsign, "W1AW");
    }

    // ── enabled ──────────────────────────────────────────────

    #[test]
    fn enabled_flag() {
        let enabled = Handle::open(Path::new(":memory:"), true).unwrap();
        assert!(enabled.enabled().unwrap());
        let disabled = Handle::open(Path::new(":memory:"), false).unwrap();
        assert!(!disabled.enabled().unwrap());
    }
}
