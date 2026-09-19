// SPDX-License-Identifier: MIT

//! SQLite-backed MHeard (heard stations) store.
//!
//! Uses [`DbActor`](crate::store::actor::DbActor) to dispatch SQL operations on a
//! dedicated thread.  The database is the single source of truth for heard
//! station data — there is no separate in-memory cache.
//!
//! The [`Handle`] is cloneable and can be shared across components (HTTP
//! routes, tick loop, driver manager, etc.) without going through the
//! Node's request dispatch.  All operations are serialized by the actor
//! thread.
//!
//! Timestamps are stored as RFC 3339 strings (e.g. `2026-03-04T14:30:00+00:00`),
//! which are naturally orderable by SQLite's text comparison.

use std::path::Path;

use crate::types::mheard;
use crate::types::station;
use jiff::Timestamp;
use rusqlite::{Connection, params};

use crate::store::actor::DbActor;
use crate::store::error::StoreError;
use crate::store::schema;

/// How many stations to remember, and to show, when the station's
/// configuration says nothing.
pub const KEEP: usize = 500;

/// Cloneable handle to the SQLite MHeard store.
///
/// Cloning shares the same underlying actor thread and database connection.
/// All operations take `&self` because the actor serializes access.
#[derive(Clone)]
pub struct Handle {
    db: DbActor,
    keep: usize,
}

impl Handle {
    /// Open an MHeard store backed by SQLite at `path`, remembering
    /// `keep` stations.
    pub fn open(path: &Path, keep: usize) -> Result<Self, StoreError> {
        let db = DbActor::open(path, schema::MHEARD_SCHEMA, "mheard-store")?;
        Ok(Self { db, keep })
    }

    /// Record that a station was heard on a port.
    ///
    /// If the station (with matching mode) already exists for this port,
    /// increments its count and updates the timestamp, frequency, and
    /// locator.  Otherwise, inserts a new entry.  Nothing is deleted
    /// here: a read shows the newest `keep` of them, and
    /// [`trim`](Handle::trim) deletes the rest in its own time.
    pub fn update(&self, heard: &mheard::Heard) -> Result<(), StoreError> {
        let call_str = heard.id.to_string();
        let digis_str = heard.digis.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(" ");
        let ts = heard.timestamp.to_string();
        let mode_ch = String::from(heard.mode.as_char());
        let freq = heard.frequency.clone();
        let loc = heard.locator.clone();
        let port = heard.port.clone().unwrap_or_default();
        self.db.call(move |conn| {
            do_update(conn, &port, &call_str, &digis_str, &mode_ch, &ts, &freq, &loc)
        })?
    }

    /// Load all entries for a specific port, most recently heard first.
    pub fn entries_for_port(&self, port: &str) -> Result<Vec<mheard::Entry>, StoreError> {
        let port = port.to_owned();
        let keep = self.keep;
        self.db.call(move |conn| do_entries_for_port(conn, &port, keep))?
    }

    /// Load all entries across all ports, most recently heard first.
    pub fn all_entries(&self) -> Result<Vec<mheard::Entry>, StoreError> {
        let keep = self.keep;
        self.db.call(move |conn| do_all_entries(conn, keep))?
    }

    pub fn trim(&self) -> Result<usize, StoreError> {
        let keep = self.keep;
        self.db.call(move |conn| {
            conn.execute(
                "DELETE FROM mheard WHERE rowid NOT IN (\
                    SELECT rowid FROM mheard ORDER BY last_heard DESC LIMIT ?1\
                 )",
                params![keep as i64],
            )
            .map_err(|e| StoreError::Database(format!("mheard trim: {e}")))
        })?
    }

    /// Remove all entries.
    pub fn clear_all(&self) -> Result<(), StoreError> {
        self.db.call(|conn| {
            conn.execute("DELETE FROM mheard", [])
                .map(|_| ())
                .map_err(|e| StoreError::Database(format!("mheard clear_all: {e}")))
        })?
    }

    /// Remove all entries for a specific port.
    pub fn clear_port(&self, port: &str) -> Result<(), StoreError> {
        let port = port.to_owned();
        self.db.call(move |conn| {
            conn.execute("DELETE FROM mheard WHERE port = ?1", params![port])
                .map(|_| ())
                .map_err(|e| StoreError::Database(format!("mheard clear_port: {e}")))
        })?
    }

    /// Remove entries older than the given cutoff time.
    pub fn clear_older_than(&self, cutoff: Timestamp) -> Result<usize, StoreError> {
        let ts = cutoff.to_string();
        self.db.call(move |conn| {
            conn.execute("DELETE FROM mheard WHERE last_heard < ?1", params![ts])
                .map_err(|e| StoreError::Database(format!("mheard clear_older_than: {e}")))
        })?
    }

    /// Return the total number of stored entries.
    pub fn count(&self) -> Result<usize, StoreError> {
        self.db.call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM mheard", [], |row| row.get::<_, i64>(0))
                .map(|n| n as usize)
                .map_err(|e| StoreError::Database(format!("mheard count: {e}")))
        })?
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn do_update(
    conn: &Connection,
    port: &str,
    call: &str,
    digis: &str,
    mode: &str,
    timestamp: &str,
    frequency: &str,
    locator: &str,
) -> Result<(), StoreError> {
    // Try to update existing entry first (same port, callsign, mode).
    let updated = conn
        .execute(
            "UPDATE mheard SET count = count + 1, last_heard = ?1, digis = ?2, \
             frequency = ?3, locator = ?4 \
             WHERE port = ?5 AND callsign = ?6 AND mode = ?7",
            params![timestamp, digis, frequency, locator, port, call, mode],
        )
        .map_err(|e| StoreError::Database(format!("mheard update: {e}")))?;

    if updated > 0 {
        return Ok(());
    }

    // New entry — insert it.
    conn.execute(
        "INSERT INTO mheard (port, callsign, mode, count, last_heard, digis, frequency, locator) \
         VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7)",
        params![port, call, mode, timestamp, digis, frequency, locator],
    )
    .map_err(|e| StoreError::Database(format!("mheard insert: {e}")))?;

    Ok(())
}

/// Parse an RFC 3339 timestamp string into a `Timestamp`.
fn parse_timestamp(s: &str) -> Result<Timestamp, StoreError> {
    s.parse::<Timestamp>().map_err(|e| StoreError::Database(format!("bad timestamp {s:?}: {e}")))
}

/// Parse a mode character into an `mheard::Mode`, defaulting to Packet.
fn parse_mode(s: &str) -> mheard::Mode {
    s.chars().next().and_then(mheard::Mode::from_char).unwrap_or(mheard::Mode::Packet)
}

#[allow(clippy::too_many_arguments)]
fn row_to_entry(
    port: &str,
    callsign: &str,
    mode: &str,
    count: u32,
    last_heard_str: &str,
    digis_str: &str,
    frequency: &str,
    locator: &str,
) -> Result<mheard::Entry, StoreError> {
    Ok(mheard::Entry {
        id: station::Id::parse(callsign)
            .map_err(|_| StoreError::Database(format!("bad callsign: {callsign}")))?,
        port: (!port.is_empty()).then(|| port.to_owned()),
        count,
        last_heard: parse_timestamp(last_heard_str)?,
        mode: parse_mode(mode),
        digis: parse_digi_path(digis_str),
        frequency: frequency.to_owned(),
        locator: locator.to_owned(),
    })
}

fn do_entries_for_port(
    conn: &Connection,
    port: &str,
    keep: usize,
) -> Result<Vec<mheard::Entry>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT callsign, mode, count, last_heard, digis, frequency, locator \
             FROM mheard WHERE port = ?1 ORDER BY last_heard DESC LIMIT ?2",
        )
        .map_err(|e| StoreError::Database(format!("mheard entries prepare: {e}")))?;

    let rows = stmt
        .query_map(params![port, keep as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)? as u32,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .map_err(|e| StoreError::Database(format!("mheard entries query: {e}")))?;

    rows.filter_map(|r| r.ok())
        .map(|(callsign, mode, count, ts, digis, freq, loc)| {
            row_to_entry(port, &callsign, &mode, count, &ts, &digis, &freq, &loc)
        })
        .collect()
}

fn do_all_entries(conn: &Connection, keep: usize) -> Result<Vec<mheard::Entry>, StoreError> {
    let mut stmt = conn
        .prepare(
            "SELECT port, callsign, mode, count, last_heard, digis, frequency, locator \
             FROM mheard ORDER BY last_heard DESC LIMIT ?1",
        )
        .map_err(|e| StoreError::Database(format!("mheard all_entries prepare: {e}")))?;

    let rows = stmt
        .query_map(params![keep as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)? as u32,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
            ))
        })
        .map_err(|e| StoreError::Database(format!("mheard all_entries query: {e}")))?;

    rows.filter_map(|r| r.ok())
        .map(|(port, callsign, mode, count, ts, digis, freq, loc)| {
            row_to_entry(&port, &callsign, &mode, count, &ts, &digis, &freq, &loc)
        })
        .collect()
}

/// Parse a space-separated digi path string into station IDs.
fn parse_digi_path(s: &str) -> Vec<station::Id> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split_whitespace().filter_map(|d| station::Id::parse(d).ok()).collect()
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
        station::Id::parse(s).unwrap()
    }

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    /// Build a basic Heard record for testing.
    fn heard(port: &str, call_str: &str, mode: mheard::Mode, when: Timestamp) -> mheard::Heard {
        mheard::Heard {
            id: call(call_str),
            port: Some(port.to_owned()),
            mode,
            timestamp: when,
            digis: Vec::new(),
            frequency: String::new(),
            locator: String::new(),
        }
    }

    #[test]
    fn update_new_station() {
        let store = open_memory();
        store.update(&heard("vhf0", "N7LEM", mheard::Mode::Packet, ts(1000))).unwrap();

        let entries = store.entries_for_port("vhf0").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, call("N7LEM"));
        assert_eq!(entries[0].count, 1);
        assert_eq!(entries[0].last_heard, ts(1000));
        assert_eq!(entries[0].mode, mheard::Mode::Packet);
    }

    #[test]
    fn update_existing_increments_count() {
        let store = open_memory();
        store.update(&heard("vhf0", "N7LEM", mheard::Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf0", "N7LEM", mheard::Mode::Packet, ts(2000))).unwrap();
        store.update(&heard("vhf0", "N7LEM", mheard::Mode::Packet, ts(3000))).unwrap();

        let entries = store.entries_for_port("vhf0").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].count, 3);
        assert_eq!(entries[0].last_heard, ts(3000));
    }

    #[test]
    fn different_modes_are_separate() {
        let store = open_memory();
        store.update(&heard("vhf0", "N7LEM", mheard::Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf0", "N7LEM", mheard::Mode::Connected, ts(2000))).unwrap();

        let entries = store.entries_for_port("vhf0").unwrap();
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn multi_port() {
        let store = open_memory();
        store.update(&heard("vhf0", "AA1AA", mheard::Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf1", "BB2BB", mheard::Mode::Packet, ts(2000))).unwrap();
        store.update(&heard("vhf0", "CC3CC", mheard::Mode::Packet, ts(3000))).unwrap();

        assert_eq!(store.entries_for_port("vhf0").unwrap().len(), 2);
        assert_eq!(store.entries_for_port("vhf1").unwrap().len(), 1);
    }

    #[test]
    fn all_entries_sorted_by_time() {
        let store = open_memory();
        store.update(&heard("vhf0", "AA1AA", mheard::Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf1", "BB2BB", mheard::Mode::Packet, ts(3000))).unwrap();
        store.update(&heard("vhf0", "CC3CC", mheard::Mode::Packet, ts(2000))).unwrap();

        let all = store.all_entries().unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, call("BB2BB")); // most recent
        assert_eq!(all[1].id, call("CC3CC"));
        assert_eq!(all[2].id, call("AA1AA")); // oldest
    }

    #[test]
    fn per_port_entries_sorted_by_time() {
        let store = open_memory();
        store.update(&heard("vhf0", "AA1AA", mheard::Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf0", "BB2BB", mheard::Mode::Packet, ts(3000))).unwrap();
        store.update(&heard("vhf0", "CC3CC", mheard::Mode::Packet, ts(2000))).unwrap();

        let entries = store.entries_for_port("vhf0").unwrap();
        assert_eq!(entries[0].id, call("BB2BB")); // most recent
        assert_eq!(entries[1].id, call("CC3CC"));
        assert_eq!(entries[2].id, call("AA1AA")); // oldest
    }

    #[test]
    fn digis_stored_and_loaded() {
        let store = open_memory();
        let digis = vec![call("W1AW"), call("K1ABC")];
        let mut h = heard("vhf0", "N7LEM", mheard::Mode::Packet, ts(1000));
        h.digis = digis;
        store.update(&h).unwrap();

        let entries = store.entries_for_port("vhf0").unwrap();
        assert_eq!(entries[0].digis.len(), 2);
        assert_eq!(entries[0].digis[0], call("W1AW"));
        assert_eq!(entries[0].digis[1], call("K1ABC"));
    }

    #[test]
    fn frequency_and_locator_stored() {
        let store = open_memory();
        let mut h = heard("vhf0", "N7LEM", mheard::Mode::Heard, ts(1000));
        h.frequency = "14.076500".into();
        h.locator = "FN20".into();
        store.update(&h).unwrap();

        let entries = store.entries_for_port("vhf0").unwrap();
        assert_eq!(entries[0].frequency, "14.076500");
        assert_eq!(entries[0].locator, "FN20");
        assert_eq!(entries[0].mode, mheard::Mode::Heard);
    }

    #[test]
    fn frequency_updated_on_rehear() {
        let store = open_memory();
        let mut h1 = heard("vhf0", "N7LEM", mheard::Mode::Heard, ts(1000));
        h1.frequency = "14.076".into();
        h1.locator = "FN20".into();
        store.update(&h1).unwrap();

        let mut h2 = heard("vhf0", "N7LEM", mheard::Mode::Heard, ts(2000));
        h2.frequency = "7.038".into();
        h2.locator = "EM48".into();
        store.update(&h2).unwrap();

        let entries = store.entries_for_port("vhf0").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].count, 2);
        assert_eq!(entries[0].frequency, "7.038");
        assert_eq!(entries[0].locator, "EM48");
    }

    #[test]
    fn clear_all_empties_store() {
        let store = open_memory();
        store.update(&heard("vhf0", "N7LEM", mheard::Mode::Packet, ts(1000))).unwrap();
        store.clear_all().unwrap();

        assert_eq!(store.count().unwrap(), 0);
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
        store.update(&heard("vhf0", "AA1AA", mheard::Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf1", "BB2BB", mheard::Mode::Packet, ts(2000))).unwrap();
        assert_eq!(store.count().unwrap(), 2);
    }

    #[test]
    fn timestamp_roundtrip_preserves_value() {
        let store = open_memory();
        let when = "2026-03-04T14:30:00Z".parse::<Timestamp>().unwrap();
        store.update(&heard("vhf0", "N7LEM", mheard::Mode::Packet, when)).unwrap();

        let entries = store.entries_for_port("vhf0").unwrap();
        assert_eq!(entries[0].last_heard, when);
    }

    #[test]
    fn a_read_shows_no_more_than_the_store_keeps() {
        let store = open_keeping(10);
        for i in 1..=15 {
            let call = format!("AA{i}X");
            store.update(&heard("vhf0", &call, mheard::Mode::Packet, ts(i as i64))).unwrap();
        }

        assert_eq!(store.count().unwrap(), 15, "nothing is deleted as a station is heard");

        let shown: Vec<String> =
            store.entries_for_port("vhf0").unwrap().iter().map(|e| e.id.to_string()).collect();
        assert_eq!(shown.len(), 10);
        assert!(shown.contains(&"AA15X".to_owned()), "the newest are the ones shown");
        assert!(!shown.contains(&"AA5X".to_owned()), "the oldest are not: {shown:?}");
    }

    #[test]
    fn trim_deletes_what_a_read_would_not_show() {
        let store = open_keeping(10);
        for i in 1..=15 {
            let call = format!("AA{i}X");
            store.update(&heard("vhf0", &call, mheard::Mode::Packet, ts(i as i64))).unwrap();
        }

        assert_eq!(store.trim().unwrap(), 5, "the five past what it keeps");
        assert_eq!(store.count().unwrap(), 10);
        assert_eq!(store.trim().unwrap(), 0, "and nothing the next time");
    }

    #[test]
    fn clear_port_only_affects_target() {
        let store = open_memory();
        store.update(&heard("vhf0", "AA1AA", mheard::Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf1", "BB2BB", mheard::Mode::Packet, ts(2000))).unwrap();
        store.update(&heard("vhf0", "CC3CC", mheard::Mode::Packet, ts(3000))).unwrap();

        store.clear_port("vhf0").unwrap();

        assert!(store.entries_for_port("vhf0").unwrap().is_empty());
        assert_eq!(store.entries_for_port("vhf1").unwrap().len(), 1);
    }

    #[test]
    fn clear_older_than_removes_old_entries() {
        let store = open_memory();
        store.update(&heard("vhf0", "AA1AA", mheard::Mode::Packet, ts(1000))).unwrap();
        store.update(&heard("vhf0", "BB2BB", mheard::Mode::Packet, ts(2000))).unwrap();
        store.update(&heard("vhf0", "CC3CC", mheard::Mode::Packet, ts(3000))).unwrap();

        let removed = store.clear_older_than(ts(2500)).unwrap();
        assert_eq!(removed, 2); // AA1AA and BB2BB

        let entries = store.entries_for_port("vhf0").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, call("CC3CC"));
    }

    #[test]
    fn clone_shares_actor() {
        let store1 = open_memory();
        store1.update(&heard("vhf0", "N7LEM", mheard::Mode::Packet, ts(1000))).unwrap();

        let store2 = store1.clone();
        let entries = store2.all_entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, call("N7LEM"));
    }
}
