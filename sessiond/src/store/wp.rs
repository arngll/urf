// SPDX-License-Identifier: MIT

//! SQLite-backed White Pages store.
//!
//! Uses [`DbActor`] to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.

use crate::store::column_usize;
use std::path::Path;

use jiff::{SignedDuration, Timestamp};

use crate::mail::wp::logic;
use crate::types::{station, wp};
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
    pub(crate) fn open(path: &Path, enabled: bool) -> Result<Self, StoreError> {
        let db = DbActor::open(path, schema::WP_SCHEMA, "wp-store")?;
        Ok(Self { db, enabled })
    }
}

impl Handle {
    /// Apply an update to the WP record for `call`.
    ///
    /// Returns `true` if the update was accepted, `false` if rejected.
    pub(crate) fn update(
        &self,
        call: &station::Callsign,
        wp_type: wp::Type,
        info: &wp::UpdateInfo,
        at: Timestamp,
    ) -> Result<bool, StoreError> {
        let call = call.clone();
        let info = info.clone();
        self.db.call(move |conn| do_update(conn, call, wp_type, &info, at))
    }

    /// Reset the changed flag on all records.
    pub fn clear_changed(&self) -> Result<(), StoreError> {
        self.db.call(|conn| conn.execute("UPDATE wp_records SET changed = 0", []).map(|_| ()))
    }

    /// Promote secondary records to primary after stability threshold.
    pub(crate) fn housekeeping(&self, now: Timestamp) -> Result<(), StoreError> {
        self.db.call(move |conn| do_housekeeping(conn, now))
    }

    /// Look up the WP record for a callsign.
    pub(crate) fn lookup(
        &self,
        call: &station::Callsign,
    ) -> Result<Option<wp::Record>, StoreError> {
        let call = call.clone();
        self.db.call(move |conn| do_lookup(conn, &call))
    }

    /// Look up the home BBS for a callsign.
    pub(crate) fn lookup_homebbs(
        &self,
        call: &station::Callsign,
    ) -> Result<Option<String>, StoreError> {
        let call = call.clone();
        self.db.call(move |conn| {
            Ok::<_, StoreError>(
                do_lookup(conn, &call)?
                    .and_then(|record| logic::resolve_homebbs(&record).map(String::from)),
            )
        })
    }

    pub(crate) fn matching(&self, query: &Query) -> Result<Vec<wp::Record>, StoreError> {
        let query = query.clone();
        self.db.call(move |conn| do_matching(conn, &query))
    }

    /// Return the total number of stored records.
    pub(crate) fn record_count(&self) -> Result<usize, StoreError> {
        self.db.call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM wp_records", [], |row| {
                row.get::<_, i64>(0).and_then(column_usize)
            })
        })
    }

    /// Return all stored records.
    pub(crate) fn all_records(&self) -> Result<Vec<wp::Record>, StoreError> {
        self.db.call(do_all_records)
    }

    /// Return only records with the changed flag set.
    pub fn changed_records(&self) -> Result<Vec<wp::Record>, StoreError> {
        self.db.call(do_changed_records)
    }

    /// Whether the WP subsystem is enabled.
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Generate a WP broadcast message from changed records.
    pub fn create_wp_broadcast(
        &self,
        max_age: SignedDuration,
        now: Timestamp,
    ) -> Result<Option<String>, StoreError> {
        self.db.call(move |conn| {
            Ok::<_, StoreError>(logic::create_broadcast(do_all_records(conn)?.iter(), max_age, now))
        })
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
    let callsign: String = row.get("callsign")?;
    let callsign = station::Callsign::new(&callsign)
        .map_err(|e| corrupt(format!("callsign {callsign:?}: {e}")))?;
    Ok(wp::Record {
        callsign,
        name: row.get("name")?,
        wp_type,
        changed: row.get::<_, i64>("changed")? != 0,
        seen_count: row.get("seen_count")?,
        last_modified: seconds(row.get("last_modified")?)?,
        last_seen: seconds(row.get("last_seen")?)?,
        first_homebbs: row.get("first_homebbs")?,
        second_homebbs: row.get("second_homebbs")?,
        first_zip: row.get("first_zip")?,
        second_zip: row.get("second_zip")?,
        first_qth: row.get("first_qth")?,
        second_qth: row.get("second_qth")?,
    })
}

fn seconds(stored: i64) -> rusqlite::Result<Option<Timestamp>> {
    if stored == 0 {
        return Ok(None);
    }
    Timestamp::from_second(stored).map(Some).map_err(|_| corrupt(format!("timestamp {stored}")))
}

fn do_lookup(conn: &Connection, call: &station::Callsign) -> rusqlite::Result<Option<wp::Record>> {
    conn.query_row(
        "SELECT * FROM wp_records WHERE callsign = ?1",
        params![call.as_str()],
        row_to_record,
    )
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
    call: station::Callsign,
    wp_type: wp::Type,
    info: &wp::UpdateInfo,
    at: Timestamp,
) -> Result<bool, StoreError> {
    let mut record = do_lookup(conn, &call)?.unwrap_or_else(|| wp::Record::new(call));
    let accepted = logic::apply_update(&mut record, wp_type, info, at);
    do_write(conn, &record)?;
    Ok(accepted)
}

fn do_write(conn: &Connection, record: &wp::Record) -> Result<(), StoreError> {
    conn.execute(
        "INSERT OR REPLACE INTO wp_records (callsign, name, wp_type, changed, seen_count, \
         last_modified, last_seen, first_homebbs, second_homebbs, \
         first_zip, second_zip, first_qth, second_qth) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            record.callsign.as_str(),
            record.name,
            record.wp_type.as_char().to_string(),
            record.changed,
            record.seen_count,
            record.last_modified.map_or(0, jiff::Timestamp::as_second),
            record.last_seen.map_or(0, jiff::Timestamp::as_second),
            record.first_homebbs,
            record.second_homebbs,
            record.first_zip,
            record.second_zip,
            record.first_qth,
            record.second_qth,
        ],
    )?;
    Ok(())
}

fn do_housekeeping(conn: &Connection, now: Timestamp) -> Result<(), StoreError> {
    for mut record in do_all_records(conn)? {
        if logic::promote_if_stable(&mut record, now) {
            do_write(conn, &record)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::wp;

    fn call(text: &str) -> station::Callsign {
        station::Callsign::new(text).unwrap()
    }

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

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
        assert!(store.lookup(&call("N7LEM")).unwrap().is_none());
    }

    #[test]
    fn insert_and_lookup() {
        let store = open_store();
        let info = user_info("Dan", "W1AW", "CT", "06117");
        store.update(&call("N7LEM"), wp::Type::User, &info, at(1_700_000_000)).unwrap();

        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(rec.callsign.as_str(), "N7LEM");
        assert_eq!(rec.name, "Dan");
        assert_eq!(rec.wp_type, wp::Type::User);
        assert!(rec.changed);
    }

    #[test]
    fn record_count_after_inserts() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Dan", "W1AW", "", ""), at(1000))
            .unwrap();
        store
            .update(&call("W1AW"), wp::Type::User, &user_info("ARRL", "W1AW", "", ""), at(1001))
            .unwrap();
        assert_eq!(store.record_count().unwrap(), 2);
    }

    // ── dual-copy semantics ──────────────────────────────────

    #[test]
    fn a_stations_own_word_sets_both_copies() {
        let store = open_store();
        let info = user_info("Dan", "W1AW", "CT", "06117");
        store.update(&call("N7LEM"), wp::Type::User, &info, at(1000)).unwrap();

        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(
            (rec.first_homebbs.as_str(), rec.first_qth.as_str(), rec.first_zip.as_str()),
            ("W1AW", "CT", "06117")
        );
        assert_eq!(
            (rec.second_homebbs.as_str(), rec.second_qth.as_str(), rec.second_zip.as_str()),
            ("W1AW", "CT", "06117")
        );
    }

    #[test]
    fn an_inference_is_what_we_last_heard_and_fills_what_we_had_nothing_for() {
        let store = open_store();
        let info = user_info("Dan", "VK2DOT", "NSW", "2000");
        store.update(&call("N7LEM"), wp::Type::Inferred, &info, at(1000)).unwrap();

        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!((rec.second_homebbs.as_str(), rec.second_qth.as_str()), ("VK2DOT", "NSW"));
        assert_eq!((rec.first_homebbs.as_str(), rec.first_qth.as_str()), ("VK2DOT", "NSW"));
    }

    #[test]
    fn a_guess_is_kept_as_a_guess() {
        let store = open_store();
        let info = user_info("", "VK2DOT", "", "");
        store.update(&call("N7LEM"), wp::Type::Guessed, &info, at(1000)).unwrap();

        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(rec.second_homebbs, "VK2DOT");
        assert_eq!(rec.first_homebbs, "VK2DOT");
        assert_eq!(rec.wp_type, wp::Type::Guessed);
    }

    // ── authority rejection ──────────────────────────────────

    #[test]
    fn a_lesser_update_sets_only_what_we_last_heard() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Dan", "W1AW", "", ""), at(1000))
            .unwrap();
        let accepted = store
            .update(&call("N7LEM"), wp::Type::Inferred, &user_info("X", "VK2DOT", "", ""), at(2000))
            .unwrap();
        assert!(accepted, "counted, though it moves only what we last heard");
        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(
            (
                rec.name.as_str(),
                rec.wp_type,
                rec.first_homebbs.as_str(),
                rec.second_homebbs.as_str()
            ),
            ("Dan", wp::Type::User, "W1AW", "VK2DOT")
        );
    }

    #[test]
    fn an_update_older_than_the_record_is_refused_but_counts_as_a_sighting() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Dan", "W1AW", "", ""), at(2000))
            .unwrap();
        let accepted = store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Old", "OLDER", "", ""), at(1000))
            .unwrap();
        assert!(!accepted);
        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!((rec.name.as_str(), rec.first_homebbs.as_str()), ("Dan", "W1AW"));
        assert_eq!((rec.seen_count, rec.last_seen), (2, Some(at(2000))));
    }

    #[test]
    fn same_authority_accepted() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Dan", "W1AW", "", ""), at(1000))
            .unwrap();
        let accepted = store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Daniel", "W1AW", "", ""), at(2000))
            .unwrap();
        assert!(accepted);

        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(rec.name, "Daniel");
    }

    #[test]
    fn higher_authority_accepted() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::Guessed, &user_info("", "VK2DOT", "", ""), at(1000))
            .unwrap();
        let accepted = store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Dan", "W1AW", "", ""), at(2000))
            .unwrap();
        assert!(accepted);

        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(rec.wp_type, wp::Type::User);
        assert_eq!(rec.first_homebbs, "W1AW");
    }

    #[test]
    fn every_update_counts_as_having_seen_the_station() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::Guessed, &wp::UpdateInfo::default(), at(1000))
            .unwrap();
        store
            .update(&call("N7LEM"), wp::Type::Guessed, &wp::UpdateInfo::default(), at(3000))
            .unwrap();
        store
            .update(&call("N7LEM"), wp::Type::Guessed, &wp::UpdateInfo::default(), at(2000))
            .unwrap();
        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!((rec.seen_count, rec.last_seen), (3, Some(at(3000))));
    }

    #[test]
    fn what_we_last_heard_becomes_what_we_stand_by_after_thirty_days() {
        let store = open_store();
        store
            .update(
                &call("N7LEM"),
                wp::Type::User,
                &user_info("Dan", "W1AW", "CT", "06111"),
                at(1000),
            )
            .unwrap();
        store
            .update(
                &call("N7LEM"),
                wp::Type::Inferred,
                &user_info("", "VK2DOT", "NSW", "2000"),
                at(2000),
            )
            .unwrap();
        store
            .housekeeping(at(2000) + logic::PROMOTE_THRESHOLD - SignedDuration::from_secs(1))
            .unwrap();
        assert_eq!(store.lookup_homebbs(&call("N7LEM")).unwrap().as_deref(), Some("W1AW"));
        store.housekeeping(at(2000) + logic::PROMOTE_THRESHOLD).unwrap();
        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(
            (rec.first_homebbs.as_str(), rec.first_qth.as_str(), rec.first_zip.as_str()),
            ("VK2DOT", "NSW", "2000")
        );
    }

    #[test]
    fn a_broadcast_says_every_changed_record_with_a_home_bbs() {
        let store = open_store();
        store
            .update(
                &call("N7LEM"),
                wp::Type::User,
                &user_info("Dan", "W1AW", "Seattle", "98101"),
                at(19737 * 86400),
            )
            .unwrap();
        store
            .update(
                &call("VK2DOT"),
                wp::Type::Guessed,
                &wp::UpdateInfo::default(),
                at(19737 * 86400),
            )
            .unwrap();
        assert_eq!(
            store.create_wp_broadcast(SignedDuration::MAX, at(19737 * 86400)).unwrap().as_deref(),
            Some("On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle\r\n")
        );
    }

    // ── changed_records / clear_changed ──────────────────────

    #[test]
    fn new_records_are_changed() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Dan", "", "", ""), at(1000))
            .unwrap();
        let changed = store.changed_records().unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].callsign.as_str(), "N7LEM");
    }

    #[test]
    fn clear_changed_resets_flag() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Dan", "", "", ""), at(1000))
            .unwrap();
        store.clear_changed().unwrap();
        let changed = store.changed_records().unwrap();
        assert!(changed.is_empty());
    }

    // ── lookup_homebbs ───────────────────────────────────────

    #[test]
    fn lookup_homebbs_returns_first() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Dan", "W1AW", "", ""), at(1000))
            .unwrap();
        assert_eq!(store.lookup_homebbs(&call("N7LEM")).unwrap(), Some("W1AW".into()));
    }

    #[test]
    fn lookup_homebbs_empty_returns_none() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::Inferred, &user_info("", "", "", ""), at(1000))
            .unwrap();
        assert!(store.lookup_homebbs(&call("N7LEM")).unwrap().is_none());
    }

    #[test]
    fn lookup_homebbs_unknown_call() {
        let store = open_store();
        assert!(store.lookup_homebbs(&call("K9ZZZ")).unwrap().is_none());
    }

    // ── all_records ──────────────────────────────────────────

    #[test]
    fn all_records_sorted_by_callsign() {
        let store = open_store();
        store.update(&call("W1AW"), wp::Type::User, &wp::UpdateInfo::default(), at(1000)).unwrap();
        store.update(&call("N7LEM"), wp::Type::User, &wp::UpdateInfo::default(), at(1001)).unwrap();
        let all = store.all_records().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].callsign.as_str(), "N7LEM");
        assert_eq!(all[1].callsign.as_str(), "W1AW");
    }

    // ── enabled ──────────────────────────────────────────────

    #[test]
    fn enabled_flag() {
        let enabled = Handle::open(Path::new(":memory:"), true).unwrap();
        assert!(enabled.enabled());
        let disabled = Handle::open(Path::new(":memory:"), false).unwrap();
        assert!(!disabled.enabled());
    }

    #[test]
    fn a_record_whose_type_is_not_a_type_is_an_error_not_a_guess() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wp.db");
        let store = Handle::open(&path, true).unwrap();
        store
            .update(
                &call("N7LEM"),
                wp::Type::User,
                &user_info("Dan", "N7LEM", "QTH", "06111"),
                at(1),
            )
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
            store.lookup(&call("N7LEM")).unwrap_err().to_string(),
            "database: Conversion error from type Text at index: 0, wp_type \"X\"",
            "the row is refused wherever it is read"
        );
    }
}
