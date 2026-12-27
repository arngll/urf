// SPDX-License-Identifier: ISC

//! SQLite-backed MHeard (heard stations) store.
//!
//! Uses [`DbActor`] to dispatch SQL operations on a dedicated thread.  The
//! database is the single source of truth for heard station data; there is
//! no separate in-memory cache.
//!
//! The [`Handle`] is cloneable and can be shared across components (HTTP
//! pages, node commands, etc.).  All operations are serialized by the actor
//! thread.
//!
//! Timestamps are stored as RFC 3339 strings (e.g. `2026-03-04T14:30:00+00:00`),
//! which are naturally orderable by SQLite's text comparison.

use std::path::Path;
use winnow::ascii::{multispace0, multispace1};
use winnow::combinator::{delimited, separated};
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::{any, take_while};

use jiff::Timestamp;
use rusqlite::{Transaction, params};

use urf::port;
use urf::station;
use urf::stationd::heard::{Entry, Heard, Mode};
use urf_store::actor::{DbActor, Reader, Syncs};
use urf_store::error::{StoreError, corrupt};
use urf_store::{db_path, param_usize};

mod schema;
pub(crate) mod socket;

/// How many stations to remember and show if the station's configuration
/// does not say.
pub(crate) const KEEP: usize = 500;

/// Cloneable handle to the SQLite MHeard store.
///
/// Cloning shares the same underlying actor thread and database connection.
/// All operations take `&self` because the actor serializes access.
#[derive(Clone)]
pub(crate) struct Handle {
    db: DbActor,
    keep: usize,
}

impl Handle {
    /// Open an MHeard store backed by SQLite at `path`, remembering
    /// `keep` stations.
    pub(crate) fn open(path: &Path, keep: usize) -> Result<Self, StoreError> {
        let db = DbActor::open(path, &schema::MHEARD_SCHEMA, Syncs::AtCheckpoints, "mheard-store")?;
        Ok(Self { db, keep })
    }

    pub(crate) fn open_in(dir: &Path, keep: Option<usize>) -> Result<Self, StoreError> {
        let path = db_path(dir, "mheard.db")?;
        Self::open(&path, keep.unwrap_or(KEEP))
    }

    /// Record that a station was heard on a port.
    ///
    /// If the station (with matching mode) already exists for this port,
    /// increments its count and updates the timestamp, frequency, and
    /// locator.  Otherwise, inserts a new entry.  Nothing is deleted here:
    /// a read returns only the newest `keep` entries, and
    /// [`trim`](Handle::trim) deletes the rest later.
    pub(crate) fn update(&self, heard: &Heard) -> Result<(), StoreError> {
        let heard = heard.clone();
        self.db.write(move |conn| do_update(conn, &heard))
    }

    /// Load the newest `keep` entries for a specific port, most recently
    /// heard first.
    pub(crate) fn entries_for_port(&self, port: &port::Name) -> Result<Vec<Entry>, StoreError> {
        let port = port.to_owned();
        let keep = self.keep;
        self.db.read(move |conn| Ok(do_entries_for_port(conn, &port, keep)?))
    }

    /// Load the newest `keep` entries across all ports, most recently
    /// heard first.
    pub(crate) fn all_entries(&self) -> Result<Vec<Entry>, StoreError> {
        let keep = self.keep;
        self.db.read(move |conn| Ok(do_all_entries(conn, keep)?))
    }

    pub(crate) fn trim(&self) -> Result<usize, StoreError> {
        let keep = self.keep;
        self.db.write(move |conn| {
            let trimmed = conn
                .prepare_cached(
                    "DELETE FROM mheard WHERE rowid NOT IN (\
                        SELECT rowid FROM mheard ORDER BY last_heard DESC LIMIT ?1\
                     )",
                )?
                .execute(params![param_usize(keep)])?;
            Ok(trimmed)
        })
    }

    /// Return the total number of stored entries.
    #[cfg(test)]
    pub(crate) fn count(&self) -> Result<usize, StoreError> {
        self.db.read(|conn| {
            Ok(conn
                .prepare_cached("SELECT COUNT(*) FROM mheard")?
                .query_row([], |row| row.get::<_, i64>(0).and_then(urf_store::column_usize))?)
        })
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

fn do_update(conn: &Transaction<'_>, heard: &Heard) -> Result<(), StoreError> {
    let port = heard.port.as_deref().unwrap_or_default();
    let station = heard.id.to_string();
    let digis = heard.digis.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ");
    let mode = String::from(heard.mode.as_char());
    let timestamp = urf_store::db_timestamp(heard.timestamp);
    let (frequency, locator) =
        (heard.frequency.as_deref().unwrap_or(""), heard.locator.as_deref().unwrap_or(""));
    // Try to update existing entry first (same port, station, mode).
    let updated = conn
        .prepare_cached(
            "UPDATE mheard SET count = count + 1, last_heard = ?1, digis = ?2, \
                 frequency = ?3, locator = ?4 \
                 WHERE port = ?5 AND station = ?6 AND mode = ?7",
        )?
        .execute(params![timestamp, digis, frequency, locator, port, station, mode])?;

    if updated > 0 {
        return Ok(());
    }

    // New entry — insert it.
    conn.prepare_cached(
        "INSERT INTO mheard (port, station, mode, count, last_heard, digis, frequency, locator) \
         VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7)",
    )?
    .execute(params![port, station, mode, timestamp, digis, frequency, locator])?;

    Ok(())
}

/// Parse a mode character into an `Mode`.
fn parse_mode(s: &str) -> rusqlite::Result<Mode> {
    let mut input = s;
    any::<_, ContextError>
        .verify_map(Mode::from_char)
        .parse_next(&mut input)
        .map_err(|_| corrupt(format!("bad mheard mode: {s:?}")))
}

fn port_of(port: &str) -> rusqlite::Result<Option<port::Name>> {
    (!port.is_empty())
        .then(|| port.parse::<port::Name>().map_err(|e| corrupt(format!("bad port {port:?}: {e}"))))
        .transpose()
}

/// Convert a row of the mheard table to an entry, reading columns by name.
fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    let port: String = row.get("port")?;
    let station: String = row.get("station")?;
    let last_heard: String = row.get("last_heard")?;
    Ok(Entry {
        id: station
            .parse::<station::Id>()
            .map_err(|_| corrupt(format!("bad station ID: {station}")))?,
        port: port_of(&port)?,
        count: row.get("count")?,
        last_heard: last_heard
            .parse::<Timestamp>()
            .map_err(|e| corrupt(format!("bad timestamp {last_heard:?}: {e}")))?,
        mode: parse_mode(&row.get::<_, String>("mode")?)?,
        digis: parse_digi_path(&row.get::<_, String>("digis")?)?,
        frequency: said(row.get("frequency")?),
        locator: said(row.get("locator")?),
    })
}

/// A text column's value, or `None` if it is empty, which means unset.
fn said(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// The rows a statement returns, as entries.  A row that cannot be read is
/// an error and is not skipped.
fn entries(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Entry>> {
    stmt.query(params)
        .and_then(|rows| rows.and_then(row_to_entry).collect::<rusqlite::Result<Vec<_>>>())
}

fn do_entries_for_port(conn: &Reader<'_>, port: &str, keep: usize) -> rusqlite::Result<Vec<Entry>> {
    let mut stmt = conn.prepare_cached(
        "SELECT port, station, mode, count, last_heard, digis, frequency, locator \
             FROM mheard WHERE port = ?1 ORDER BY last_heard DESC LIMIT ?2",
    )?;
    entries(&mut stmt, params![port, param_usize(keep)])
}

fn do_all_entries(conn: &Reader<'_>, keep: usize) -> rusqlite::Result<Vec<Entry>> {
    let mut stmt = conn.prepare_cached(
        "SELECT port, station, mode, count, last_heard, digis, frequency, locator \
             FROM mheard ORDER BY last_heard DESC LIMIT ?1",
    )?;
    entries(&mut stmt, params![param_usize(keep)])
}

/// Parse a space-separated digi path string into station IDs.
fn parse_digi_path(s: &str) -> rusqlite::Result<Vec<station::Id>> {
    digis.parse(s).map_err(|_| corrupt(format!("bad digi path: {s:?}")))
}

fn digis(input: &mut &str) -> ModalResult<Vec<station::Id>> {
    let digi = take_while(1.., |c: char| !c.is_whitespace())
        .verify_map(|d: &str| d.parse::<station::Id>().ok());
    delimited(multispace0, separated(0.., digi, multispace1), multispace0).parse_next(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn open_memory() -> Handle {
        Handle::open(Path::new(":memory:"), KEEP).unwrap()
    }

    fn open_keeping(keep: usize) -> Handle {
        Handle::open(Path::new(":memory:"), keep).unwrap()
    }

    fn call(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    /// Build a basic Heard record for testing.
    fn heard(port: &str, call_str: &str, mode: Mode, when: Timestamp) -> Heard {
        Heard {
            id: call(call_str),
            port: Some(port.parse::<port::Name>().unwrap()),
            mode,
            timestamp: when,
            digis: Vec::new(),
            frequency: None,
            locator: None,
        }
    }

    #[test]
    fn the_heard_list_does_not_sync_every_commit() {
        const NORMAL: i64 = 1;
        let synchronous = open_memory()
            .db
            .write(|tx| {
                Ok::<_, StoreError>(
                    tx.query_row("PRAGMA synchronous", [], |row| row.get::<_, i64>(0))?,
                )
            })
            .unwrap();
        assert_eq!(synchronous, NORMAL);
    }

    #[test]
    fn update_new_station() {
        let store = open_memory();
        store.update(&heard("vhf0", "N7LEM", Mode::Packet, ts(1000))).unwrap();

        let entries = store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, call("N7LEM"));
        assert_eq!(entries[0].count, 1);
        assert_eq!(entries[0].last_heard, ts(1000));
        assert_eq!(entries[0].mode, Mode::Packet);
    }

    #[test]
    fn update_existing_increments_count() {
        let store = open_memory();
        store.update(&heard("vhf0", "N7LEM", Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf0", "N7LEM", Mode::Packet, ts(2000))).unwrap();
        store.update(&heard("vhf0", "N7LEM", Mode::Packet, ts(3000))).unwrap();

        let entries = store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].count, 3);
        assert_eq!(entries[0].last_heard, ts(3000));
    }

    #[test]
    fn different_modes_are_separate() {
        let store = open_memory();
        store.update(&heard("vhf0", "N7LEM", Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf0", "N7LEM", Mode::Connected, ts(2000))).unwrap();

        let entries = store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap();
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn multi_port() {
        let store = open_memory();
        store.update(&heard("vhf0", "AA1AA", Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf1", "BB2BB", Mode::Packet, ts(2000))).unwrap();
        store.update(&heard("vhf0", "CC3CC", Mode::Packet, ts(3000))).unwrap();

        assert_eq!(
            store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap().len(),
            2
        );
        assert_eq!(
            store.entries_for_port(&"vhf1".parse::<urf::port::Name>().unwrap()).unwrap().len(),
            1
        );
    }

    #[test]
    fn all_entries_sorted_by_time() {
        let store = open_memory();
        store.update(&heard("vhf0", "AA1AA", Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf1", "BB2BB", Mode::Packet, ts(3000))).unwrap();
        store.update(&heard("vhf0", "CC3CC", Mode::Packet, ts(2000))).unwrap();

        let all = store.all_entries().unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, call("BB2BB")); // most recent
        assert_eq!(all[1].id, call("CC3CC"));
        assert_eq!(all[2].id, call("AA1AA")); // oldest
    }

    #[test]
    fn per_port_entries_sorted_by_time() {
        let store = open_memory();
        store.update(&heard("vhf0", "AA1AA", Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf0", "BB2BB", Mode::Packet, ts(3000))).unwrap();
        store.update(&heard("vhf0", "CC3CC", Mode::Packet, ts(2000))).unwrap();

        let entries = store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap();
        assert_eq!(entries[0].id, call("BB2BB")); // most recent
        assert_eq!(entries[1].id, call("CC3CC"));
        assert_eq!(entries[2].id, call("AA1AA")); // oldest
    }

    #[test]
    fn digis_stored_and_loaded() {
        let store = open_memory();
        let mut h = heard("vhf0", "N7LEM", Mode::Packet, ts(1000));
        h.digis = vec![call("W1AW"), call("K1ABC")];
        store.update(&h).unwrap();

        assert_eq!(
            store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap(),
            vec![Entry {
                id: call("N7LEM"),
                port: Some("vhf0".parse::<urf::port::Name>().unwrap()),
                count: 1,
                last_heard: ts(1000),
                mode: Mode::Packet,
                digis: vec![call("W1AW"), call("K1ABC")],
                frequency: None,
                locator: None,
            }]
        );
    }

    #[test]
    fn a_station_heard_with_no_frequency_or_locator_reads_back_with_none() {
        let store = open_memory();
        store.update(&heard("vhf0", "N7LEM", Mode::Heard, ts(1000))).unwrap();
        let entries = store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap();
        assert_eq!((entries[0].frequency.as_deref(), entries[0].locator.as_deref()), (None, None));
    }

    #[test]
    fn frequency_and_locator_stored() {
        let store = open_memory();
        let mut h = heard("vhf0", "N7LEM", Mode::Heard, ts(1000));
        h.frequency = Some("14.076500".into());
        h.locator = Some("FN20".into());
        store.update(&h).unwrap();

        let entries = store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap();
        assert_eq!(entries[0].frequency.as_deref(), Some("14.076500"));
        assert_eq!(entries[0].locator.as_deref(), Some("FN20"));
        assert_eq!(entries[0].mode, Mode::Heard);
    }

    #[test]
    fn frequency_updated_on_rehear() {
        let store = open_memory();
        let mut h1 = heard("vhf0", "N7LEM", Mode::Heard, ts(1000));
        h1.frequency = Some("14.076".into());
        h1.locator = Some("FN20".into());
        store.update(&h1).unwrap();

        let mut h2 = heard("vhf0", "N7LEM", Mode::Heard, ts(2000));
        h2.frequency = Some("7.038".into());
        h2.locator = Some("EM48".into());
        store.update(&h2).unwrap();

        let entries = store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].count, 2);
        assert_eq!(entries[0].frequency.as_deref(), Some("7.038"));
        assert_eq!(entries[0].locator.as_deref(), Some("EM48"));
    }

    #[test]
    fn empty_store() {
        let store = open_memory();
        assert!(store.all_entries().unwrap().is_empty());
        assert_eq!(store.count().unwrap(), 0);
    }

    #[test]
    fn count_returns_total() {
        let store = open_memory();
        store.update(&heard("vhf0", "AA1AA", Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf1", "BB2BB", Mode::Packet, ts(2000))).unwrap();
        assert_eq!(store.count().unwrap(), 2);
    }

    #[test]
    fn timestamp_roundtrip_preserves_value() {
        let store = open_memory();
        let when = "2026-03-04T14:30:00Z".parse::<Timestamp>().unwrap();
        store.update(&heard("vhf0", "N7LEM", Mode::Packet, when)).unwrap();

        let entries = store.entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap()).unwrap();
        assert_eq!(entries[0].last_heard, when);
    }

    #[test]
    fn a_read_shows_no_more_than_the_store_keeps() {
        let store = open_keeping(10);
        for i in 1..=15 {
            let call = format!("AA{i}X");
            store.update(&heard("vhf0", &call, Mode::Packet, ts(i64::from(i)))).unwrap();
        }

        assert_eq!(store.count().unwrap(), 15, "nothing is deleted as a station is heard");

        let shown: Vec<String> = store
            .entries_for_port(&"vhf0".parse::<urf::port::Name>().unwrap())
            .unwrap()
            .iter()
            .map(|e| e.id.to_string())
            .collect();
        assert_eq!(shown.len(), 10);
        assert!(shown.contains(&"AA15X".to_owned()), "the newest are the ones shown");
        assert!(!shown.contains(&"AA5X".to_owned()), "the oldest are not: {shown:?}");
    }

    #[test]
    fn trim_deletes_what_a_read_would_not_show() {
        let store = open_keeping(10);
        for i in 1..=15 {
            let call = format!("AA{i}X");
            store.update(&heard("vhf0", &call, Mode::Packet, ts(i64::from(i)))).unwrap();
        }

        assert_eq!(store.trim().unwrap(), 5, "the five past what it keeps");
        assert_eq!(store.count().unwrap(), 10);
        assert_eq!(store.trim().unwrap(), 0, "and nothing the next time");
    }

    #[test]
    fn a_stations_heard_list_is_a_file_in_its_storage_and_keeps_what_the_station_says() {
        let dir = tempfile::tempdir().unwrap();
        let store = Handle::open_in(&dir.path().join("db"), Some(3)).unwrap();
        assert!(dir.path().join("db/mheard.db").is_file());
        assert_eq!(store.keep, 3);
    }

    #[test]
    fn a_store_of_another_schema_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mheard.db");
        drop(Handle::open(&path, KEEP).unwrap());
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version = 2;")
            .unwrap();

        let refused = Handle::open(&path, KEEP).map(drop).unwrap_err();

        assert_eq!(
            refused.to_string(),
            format!(
                "{}: the database has schema version 2, and this program needs version 1",
                path.display()
            )
        );
    }

    #[test]
    fn a_heard_list_that_cannot_be_opened_fails_the_opening() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("mheard.db")).unwrap();
        assert!(Handle::open_in(dir.path(), None).is_err());
    }

    #[test]
    fn clone_shares_actor() {
        let store1 = open_memory();
        store1.update(&heard("vhf0", "N7LEM", Mode::Packet, ts(1000))).unwrap();

        let store2 = store1.clone();
        let entries = store2.all_entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, call("N7LEM"));
    }
}
