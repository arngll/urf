// SPDX-License-Identifier: MIT

//! SQLite-backed White Pages store.
//!
//! Uses [`DbActor`] to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.

use std::path::Path;

use crate::types::wp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::store::Query;
use crate::store::error::{StoreError, corrupt};

use crate::store::actor::DbActor;
use crate::store::schema;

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

impl Handle {
    /// Apply an update to the WP record for `call`.
    ///
    /// Returns `true` if the update was accepted, `false` if rejected.
    pub fn update(
        &self,
        call: &str,
        wp_type: wp::Type,
        info: &wp::UpdateInfo,
        timestamp: u64,
    ) -> Result<bool, StoreError> {
        let call = call.to_string();
        let info = info.clone();
        self.db.call(move |conn| do_update(conn, &call, wp_type, &info, timestamp))
    }

    /// Increment the seen counter and update last-seen timestamp.
    pub fn bump_seen(&self, call: &str, timestamp: u64) -> Result<(), StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            conn.execute(
                "UPDATE wp_records SET seen_count = seen_count + 1, last_seen = ?1 \
                 WHERE callsign = ?2",
                params![timestamp as i64, call],
            )
            .map(|_| ())
        })
    }

    /// Reset the changed flag on all records.
    pub fn clear_changed(&self) -> Result<(), StoreError> {
        self.db.call(|conn| conn.execute("UPDATE wp_records SET changed = 0", []).map(|_| ()))
    }

    /// Promote secondary records to primary after stability threshold.
    pub fn housekeeping(&self, _now: u64) -> Result<(), StoreError> {
        // WP promotion logic deferred to full implementation.
        Ok(())
    }

    /// Look up the WP record for a callsign.
    pub fn lookup(&self, call: &str) -> Result<Option<wp::Record>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| do_lookup(conn, &call))
    }

    /// Look up the home BBS for a callsign.
    pub fn lookup_homebbs(&self, call: &str) -> Result<Option<String>, StoreError> {
        let call = call.to_string();
        self.db.call(move |conn| {
            conn.query_row(
                "SELECT first_homebbs FROM wp_records WHERE callsign = ?1",
                params![call],
                |row| row.get(0),
            )
            .optional()
            .map(|opt| opt.filter(|hb: &String| !hb.is_empty()))
        })
    }

    pub fn matching(&self, query: &Query) -> Result<Vec<wp::Record>, StoreError> {
        let query = query.clone();
        self.db.call(move |conn| do_matching(conn, &query))
    }

    /// Return the total number of stored records.
    pub fn record_count(&self) -> Result<usize, StoreError> {
        self.db.call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM wp_records", [], |row| row.get::<_, i64>(0))
                .map(|n| n as usize)
        })
    }

    /// Return all stored records.
    pub fn all_records(&self) -> Result<Vec<wp::Record>, StoreError> {
        self.db.call(do_all_records)
    }

    /// Return only records with the changed flag set.
    pub fn changed_records(&self) -> Result<Vec<wp::Record>, StoreError> {
        self.db.call(do_changed_records)
    }

    /// Whether the WP subsystem is enabled.
    pub fn enabled(&self) -> Result<bool, StoreError> {
        Ok(self.enabled)
    }

    /// Generate a WP broadcast message from changed records.
    pub fn create_wp_broadcast(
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

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<wp::Record> {
    let wp_type: String = row.get("wp_type")?;
    let wp_type = wp_type
        .chars()
        .next()
        .and_then(wp::Type::from_char)
        .ok_or_else(|| corrupt(format!("wp_type {wp_type:?}")))?;
    Ok(wp::Record {
        callsign: row.get("callsign")?,
        name: row.get("name")?,
        wp_type,
        changed: row.get::<_, i64>("changed")? != 0,
        seen_count: row.get("seen_count")?,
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

fn do_lookup(conn: &Connection, call: &str) -> rusqlite::Result<Option<wp::Record>> {
    conn.query_row("SELECT * FROM wp_records WHERE callsign = ?1", params![call], row_to_record)
        .optional()
}

fn do_matching(conn: &Connection, query: &Query) -> Result<Vec<wp::Record>, StoreError> {
    let (clause, value) = query.clause("first_homebbs", "first_zip");
    let sql = format!("SELECT * FROM wp_records WHERE {clause} ORDER BY callsign ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![value], row_to_record)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn do_all_records(conn: &Connection) -> Result<Vec<wp::Record>, StoreError> {
    let mut stmt = conn.prepare("SELECT * FROM wp_records ORDER BY callsign ASC")?;
    let rows = stmt.query_map([], row_to_record)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn do_changed_records(conn: &Connection) -> Result<Vec<wp::Record>, StoreError> {
    let mut stmt =
        conn.prepare("SELECT * FROM wp_records WHERE changed != 0 ORDER BY callsign ASC")?;
    let rows = stmt.query_map([], row_to_record)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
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
            params![call, name, wp_type.as_char().to_string(), timestamp as i64, homebbs, zip, qth],
        )?;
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
                wp_type.as_char().to_string(),
                timestamp as i64,
                first_hb,
                second_hb,
                first_zip,
                second_zip,
                first_qth,
                second_qth,
            ],
        )?;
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

    #[test]
    fn a_record_whose_type_is_not_a_type_is_an_error_not_a_guess() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wp.db");
        let store = Handle::open(&path, true).unwrap();
        store
            .update("N7LEM", wp::Type::User, &user_info("Dan", "N7LEM", "QTH", "06111"), 1)
            .unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute("UPDATE wp_records SET wp_type = 'X' WHERE callsign = 'N7LEM'", [])
            .unwrap();

        let err = store.all_records().unwrap_err();
        assert_eq!(
            err.to_string(),
            "database: Conversion error from type Text at index: 0, wp_type \"X\""
        );
        assert_eq!(
            store.lookup("N7LEM").unwrap_err().to_string(),
            "database: Conversion error from type Text at index: 0, wp_type \"X\"",
            "the row is refused wherever it is read"
        );
    }
}
