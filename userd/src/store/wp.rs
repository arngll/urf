// SPDX-License-Identifier: ISC

//! SQLite-backed White Pages store.
//!
//! Uses [`DbActor`] to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.

pub mod logic;

use std::path::Path;
use urf_store::actor::Reader;
use urf_store::column_usize;

use jiff::Timestamp;

use rusqlite::{OptionalExtension, Transaction, params};
use urf::station;
use urf_mail::message;
use userd_client::wp;

use urf_store::error::StoreError;
use urf_store::error::corrupt;

use crate::store::read_homebbs;
use crate::store::schema;
use urf_store::actor::DbActor;

/// Handle to the SQLite WP store.
#[derive(Clone)]
pub struct Handle {
    db: DbActor,
}

impl Handle {
    /// Open a WP store backed by SQLite at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let db = DbActor::open(path, schema::WP_SCHEMA, "wp-store")?;
        Ok(Self { db })
    }

    pub(in crate::store) fn on(db: DbActor) -> Self {
        Self { db }
    }
}

impl Handle {
    /// Apply an update to the WP record for `call`.
    ///
    /// Returns `true` if the update was accepted, `false` if rejected.
    pub fn update(
        &self,
        call: &station::Callsign,
        wp_type: wp::Type,
        info: &wp::UpdateInfo,
        at: Timestamp,
    ) -> Result<bool, StoreError> {
        let call = *call;
        let info = info.clone();
        self.db.write(move |conn| do_update(conn, call, wp_type, &info, at))
    }

    pub fn clear_changed(&self, said: &[wp::Record]) -> Result<(), StoreError> {
        let said = said.to_vec();
        self.db.write(move |conn| do_clear_changed(conn, &said))
    }

    /// Promote secondary records to primary after stability threshold.
    pub fn housekeeping(&self, now: Timestamp) -> Result<(), StoreError> {
        self.db.write(move |conn| do_housekeeping(conn, now))
    }

    /// Look up the WP record for a callsign.
    pub fn lookup(&self, call: &station::Callsign) -> Result<Option<wp::Record>, StoreError> {
        let call = *call;
        self.db.read(move |conn| Ok(do_lookup(conn, &call)?))
    }

    /// Look up the home BBS for a callsign.
    pub fn lookup_homebbs(
        &self,
        call: &station::Callsign,
    ) -> Result<Option<message::At>, StoreError> {
        let call = *call;
        self.db.read(move |conn| {
            Ok::<_, StoreError>(
                do_lookup(conn, &call)?.and_then(|record| record.homebbs().cloned()),
            )
        })
    }

    /// Return the total number of stored records.
    pub fn record_count(&self) -> Result<usize, StoreError> {
        self.db.read(|conn| {
            Ok(conn
                .prepare_cached("SELECT COUNT(*) FROM wp_records")?
                .query_row([], |row| row.get::<_, i64>(0).and_then(column_usize))?)
        })
    }

    /// Return all stored records.
    pub fn all_records(&self) -> Result<Vec<wp::Record>, StoreError> {
        self.db.read(do_all_records)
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
    let homebbs = |column: &str| {
        let text: String = row.get(column)?;
        read_homebbs(&callsign, column, &text)
    };
    Ok(wp::Record {
        callsign,
        name: row.get("name")?,
        wp_type,
        changed: row.get::<_, i64>("changed")? != 0,
        seen_count: row.get("seen_count")?,
        last_modified: seconds(row.get("last_modified")?)?,
        last_seen: seconds(row.get("last_seen")?)?,
        first_homebbs: homebbs("first_homebbs")?,
        second_homebbs: homebbs("second_homebbs")?,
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

fn do_lookup(conn: &Reader<'_>, call: &station::Callsign) -> rusqlite::Result<Option<wp::Record>> {
    conn.prepare_cached("SELECT * FROM wp_records WHERE callsign = ?1")?
        .query_row(params![call.as_str()], row_to_record)
        .optional()
}

fn do_all_records(conn: &Reader<'_>) -> Result<Vec<wp::Record>, StoreError> {
    let mut stmt = conn.prepare_cached("SELECT * FROM wp_records ORDER BY callsign ASC")?;
    let rows = stmt.query_map([], row_to_record)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub(in crate::store) fn do_update(
    conn: &Transaction<'_>,
    call: station::Callsign,
    wp_type: wp::Type,
    info: &wp::UpdateInfo,
    at: Timestamp,
) -> Result<bool, StoreError> {
    let Some(call) = wp::callsign(call.as_str()) else {
        return Ok(false);
    };
    let mut record = do_lookup(&Reader::of(conn), &call)?.unwrap_or_else(|| wp::Record::new(call));
    let accepted = logic::apply_update(&mut record, wp_type, info, at);
    do_write(conn, &record)?;
    Ok(accepted)
}

fn do_write(conn: &Transaction<'_>, record: &wp::Record) -> Result<(), StoreError> {
    conn.prepare_cached(
        "INSERT OR REPLACE INTO wp_records (callsign, name, wp_type, changed, seen_count, \
         last_modified, last_seen, first_homebbs, second_homebbs, \
         first_zip, second_zip, first_qth, second_qth) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
    )?
    .execute(params![
        record.callsign.as_str(),
        record.name,
        record.wp_type.as_char().to_string(),
        record.changed,
        record.seen_count,
        record.last_modified.map_or(0, jiff::Timestamp::as_second),
        record.last_seen.map_or(0, jiff::Timestamp::as_second),
        record.first_homebbs.as_deref().unwrap_or_default(),
        record.second_homebbs.as_deref().unwrap_or_default(),
        record.first_zip,
        record.second_zip,
        record.first_qth,
        record.second_qth,
    ])?;
    Ok(())
}

fn do_clear_changed(conn: &Transaction<'_>, said: &[wp::Record]) -> Result<(), StoreError> {
    for read in said {
        let Some(record) = do_lookup(&Reader::of(conn), &read.callsign)? else {
            continue;
        };
        if !logic::changed_since(&record, read) {
            do_write(conn, &wp::Record { changed: false, ..record })?;
        }
    }
    Ok(())
}

fn do_housekeeping(conn: &Transaction<'_>, now: Timestamp) -> Result<(), StoreError> {
    for mut record in do_all_records(&Reader::of(conn))? {
        if logic::promote_if_stable(&mut record, now) {
            do_write(conn, &record)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::profile;
    use jiff::SignedDuration;
    use std::path::Path;
    use userd_client::wp;

    fn call(text: &str) -> station::Callsign {
        station::Callsign::new(text).unwrap()
    }

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    fn open_store() -> Handle {
        profile::Handle::open(Path::new(":memory:")).unwrap().white_pages()
    }

    fn user_info(name: &str, homebbs: &str, qth: &str, zip: &str) -> wp::UpdateInfo {
        wp::UpdateInfo {
            name: Some(name.to_string()),
            homebbs: message::At::new(homebbs),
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
            (
                rec.first_homebbs.as_deref().unwrap_or_default(),
                rec.first_qth.as_str(),
                rec.first_zip.as_str()
            ),
            ("W1AW", "CT", "06117")
        );
        assert_eq!(
            (
                rec.second_homebbs.as_deref().unwrap_or_default(),
                rec.second_qth.as_str(),
                rec.second_zip.as_str()
            ),
            ("W1AW", "CT", "06117")
        );
    }

    #[test]
    fn an_inference_is_what_we_last_heard_and_fills_what_we_had_nothing_for() {
        let store = open_store();
        let info = user_info("Dan", "VK2DOT", "NSW", "2000");
        store.update(&call("N7LEM"), wp::Type::Inferred, &info, at(1000)).unwrap();

        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(
            (rec.second_homebbs.as_deref().unwrap_or_default(), rec.second_qth.as_str()),
            ("VK2DOT", "NSW")
        );
        assert_eq!(
            (rec.first_homebbs.as_deref().unwrap_or_default(), rec.first_qth.as_str()),
            ("VK2DOT", "NSW")
        );
    }

    #[test]
    fn a_guess_is_kept_as_a_guess() {
        let store = open_store();
        let info = user_info("", "VK2DOT", "", "");
        store.update(&call("N7LEM"), wp::Type::Guessed, &info, at(1000)).unwrap();

        let rec = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(rec.second_homebbs, message::At::new("VK2DOT"));
        assert_eq!(rec.first_homebbs, message::At::new("VK2DOT"));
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
                rec.first_homebbs.as_deref().unwrap_or_default(),
                rec.second_homebbs.as_deref().unwrap_or_default()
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
        assert_eq!(
            (rec.name.as_str(), rec.first_homebbs.as_deref().unwrap_or_default()),
            ("Dan", "W1AW")
        );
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
        assert_eq!(rec.first_homebbs, message::At::new("W1AW"));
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
            (
                rec.first_homebbs.as_deref().unwrap_or_default(),
                rec.first_qth.as_str(),
                rec.first_zip.as_str()
            ),
            ("VK2DOT", "NSW", "2000")
        );
    }

    #[test]
    fn only_a_record_that_was_said_is_no_longer_changed() {
        let store = open_store();
        for heard in ["N7LEM", "W1AW"] {
            let info = user_info("Dan", "W1AW", "", "");
            store.update(&call(heard), wp::Type::User, &info, at(1000)).unwrap();
        }
        let said = store.lookup(&call("N7LEM")).unwrap().unwrap();

        store.clear_changed(&[said]).unwrap();

        let changed: Vec<_> = store
            .all_records()
            .unwrap()
            .into_iter()
            .map(|record| (record.callsign, record.changed))
            .collect();
        assert_eq!(changed, [(call("N7LEM"), false), (call("W1AW"), true)]);
    }

    #[test]
    fn a_record_that_changed_after_it_was_read_is_still_changed_even_within_the_second() {
        let store = open_store();
        let update = |qth: &str| {
            let info = user_info("Dan", "W1AW", qth, "");
            store.update(&call("N7LEM"), wp::Type::User, &info, at(1000)).unwrap();
        };
        update("Seattle");
        let said = store.lookup(&call("N7LEM")).unwrap().unwrap();
        update("Tacoma");

        store.clear_changed(&[said]).unwrap();

        let record = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!((record.first_qth.as_str(), record.changed), ("Tacoma", true));
    }

    #[test]
    fn a_station_seen_again_after_its_record_was_read_has_not_changed() {
        let store = open_store();
        let info = user_info("Dan", "W1AW", "Seattle", "98101");
        store.update(&call("N7LEM"), wp::Type::User, &info, at(1000)).unwrap();
        let said = store.lookup(&call("N7LEM")).unwrap().unwrap();
        store.update(&call("N7LEM"), wp::Type::User, &info, at(2000)).unwrap();

        store.clear_changed(&[said]).unwrap();

        let record = store.lookup(&call("N7LEM")).unwrap().unwrap();
        assert_eq!(
            (record.seen_count, record.last_seen, record.changed),
            (2, Some(at(2000)), false)
        );
    }

    // ── lookup_homebbs ───────────────────────────────────────

    #[test]
    fn lookup_homebbs_returns_first() {
        let store = open_store();
        store
            .update(&call("N7LEM"), wp::Type::User, &user_info("Dan", "W1AW", "", ""), at(1000))
            .unwrap();
        assert_eq!(store.lookup_homebbs(&call("N7LEM")).unwrap(), message::At::new("W1AW"));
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

    #[test]
    fn a_record_whose_type_is_not_a_type_is_an_error_not_a_guess() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles_node.db");
        let store = profile::Handle::open(&path).unwrap().white_pages();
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

    fn assert_a_damaged_home_bbs_is_an_error(column: &str) {
        let store = open_store();
        let info = user_info("Dan", "W1AW", "CT", "06117");
        store.update(&call("N7LEM"), wp::Type::User, &info, at(1000)).unwrap();
        let damage = format!("UPDATE wp_records SET {column} = 'W1 AW'");
        store.db.write(move |conn| Ok::<_, StoreError>(conn.execute(&damage, [])?)).unwrap();

        assert_eq!(
            store.lookup(&call("N7LEM")).unwrap_err().to_string(),
            format!(
                "database: Conversion error from type Text at index: 0, \
                 N7LEM: {column}: \"W1 AW\" is not a BBS"
            )
        );
    }

    #[test]
    fn a_first_home_bbs_that_is_not_one_is_an_error_that_names_the_record() {
        assert_a_damaged_home_bbs_is_an_error("first_homebbs");
    }

    #[test]
    fn a_second_home_bbs_that_is_not_one_is_an_error_that_names_the_record() {
        assert_a_damaged_home_bbs_is_an_error("second_homebbs");
    }
}
