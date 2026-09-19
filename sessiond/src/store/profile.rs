// SPDX-License-Identifier: MIT

//! SQLite-backed user profile store.
//!
//! Uses [`DbActor`](crate::store::actor::DbActor) to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.

use std::path::Path;

use crate::types::{station, user};
use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::store::Query;
use crate::store::error::StoreError;
use crate::store::parse_db_timestamp;

use crate::store::actor::DbActor;
use crate::store::schema;

/// Abstract interface for user profile storage.
///
/// Uses a `get`/`put` pattern instead of interior mutability: callers retrieve
/// an owned [`user::Profile`], mutate it, then store it back.
pub trait Store: Send + Sync {
    /// Insert or update a profile.
    fn put(&self, profile: user::Profile) -> Result<(), StoreError>;

    /// Retrieve the profile for `call`, creating a default if absent.
    fn get_or_create(
        &self,
        operator: &station::Callsign,
        now: Timestamp,
    ) -> Result<user::Profile, StoreError>;

    /// Record a login event for `call` (creates the profile if missing).
    fn record_login(&self, operator: &station::Callsign, now: Timestamp) -> Result<(), StoreError>;

    /// Retrieve the profile for `call`, if it exists.
    fn get(&self, operator: &station::Callsign) -> Result<Option<user::Profile>, StoreError>;

    /// Return the total number of stored profiles.
    fn profile_count(&self) -> Result<usize, StoreError>;

    /// Return all stored profiles.
    fn all_profiles(&self) -> Result<Vec<user::Profile>, StoreError>;

    /// Look up the home BBS for a callsign.
    fn lookup_homebbs(&self, operator: &station::Callsign) -> Result<Option<String>, StoreError>;

    fn matching(&self, query: &Query) -> Result<Vec<user::Profile>, StoreError>;
}

/// Handle to the SQLite profile store.
#[derive(Clone)]
pub struct Handle {
    db: DbActor,
}

impl Handle {
    /// Open a profile store backed by SQLite at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let db = DbActor::open(path, schema::PROFILE_SCHEMA, "profile-store")?;
        Ok(Self { db })
    }
}

impl Store for Handle {
    fn put(&self, profile: user::Profile) -> Result<(), StoreError> {
        self.db.call(move |conn| upsert_profile(conn, &profile))?
    }

    fn get_or_create(
        &self,
        operator: &station::Callsign,
        now: Timestamp,
    ) -> Result<user::Profile, StoreError> {
        let operator = operator.clone();
        self.db.call(move |conn| do_get_or_create(conn, &operator, now))?
    }

    fn record_login(&self, operator: &station::Callsign, now: Timestamp) -> Result<(), StoreError> {
        let operator = operator.clone();
        self.db.call(move |conn| {
            let call = operator.as_str();
            do_get_or_create(conn, &operator, now)?;
            conn.execute(
                "UPDATE profiles SET last_connected = ?1, connects_in = connects_in + 1 \
                 WHERE call = ?2",
                params![now.to_string(), call],
            )
            .map(|_| ())
            .map_err(|e| StoreError::Database(format!("record_login({call}): {e}")))
        })?
    }

    fn get(&self, operator: &station::Callsign) -> Result<Option<user::Profile>, StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| do_get_profile(conn, &call))?
    }

    fn profile_count(&self) -> Result<usize, StoreError> {
        self.db.call(|conn| {
            conn.query_row("SELECT COUNT(*) FROM profiles", [], |row| row.get::<_, i64>(0))
                .map(|n| n as usize)
                .map_err(|e| StoreError::Database(format!("profile_count: {e}")))
        })?
    }

    fn all_profiles(&self) -> Result<Vec<user::Profile>, StoreError> {
        self.db.call(do_all_profiles)?
    }

    fn lookup_homebbs(&self, operator: &station::Callsign) -> Result<Option<String>, StoreError> {
        let call = operator.to_string();
        self.db.call(move |conn| {
            conn.query_row("SELECT homebbs FROM profiles WHERE call = ?1", params![call], |row| {
                row.get(0)
            })
            .optional()
            .map(|opt| opt.filter(|hb: &String| !hb.is_empty()))
            .map_err(|e| StoreError::Database(format!("lookup_homebbs: {e}")))
        })?
    }

    fn matching(&self, query: &Query) -> Result<Vec<user::Profile>, StoreError> {
        let query = query.clone();
        self.db.call(move |conn| do_matching(conn, &query))?
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<user::Profile> {
    let call: String = row.get("call")?;
    let call = station::Callsign::new(&call).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("profile call {call:?}: {e}").into(),
        )
    })?;
    Ok(user::Profile {
        call,
        name: row.get("name")?,
        homebbs: row.get("homebbs")?,
        qth: row.get("qth")?,
        zip: row.get("zip")?,
        expert: row.get("expert")?,
        page_len: row.get::<_, i64>("page_len")? as u16,
        last_listed: row.get::<_, i64>("last_listed")? as u32,
        last_connected: parse_db_timestamp(&row.get::<_, String>("last_connected")?),
        created: parse_db_timestamp(&row.get::<_, String>("created")?),
        msgs_received: [
            row.get::<_, i64>("msgs_received_p")? as u32,
            row.get::<_, i64>("msgs_received_b")? as u32,
            row.get::<_, i64>("msgs_received_t")? as u32,
            row.get::<_, i64>("msgs_received_all")? as u32,
        ],
        msgs_sent: [
            row.get::<_, i64>("msgs_sent_p")? as u32,
            row.get::<_, i64>("msgs_sent_b")? as u32,
            row.get::<_, i64>("msgs_sent_t")? as u32,
            row.get::<_, i64>("msgs_sent_all")? as u32,
        ],
        msgs_rejected_in: [
            row.get::<_, i64>("msgs_rejected_in_p")? as u32,
            row.get::<_, i64>("msgs_rejected_in_b")? as u32,
            row.get::<_, i64>("msgs_rejected_in_t")? as u32,
            row.get::<_, i64>("msgs_rejected_in_all")? as u32,
        ],
        msgs_rejected_out: [
            row.get::<_, i64>("msgs_rejected_out_p")? as u32,
            row.get::<_, i64>("msgs_rejected_out_b")? as u32,
            row.get::<_, i64>("msgs_rejected_out_t")? as u32,
            row.get::<_, i64>("msgs_rejected_out_all")? as u32,
        ],
        bytes_forwarded_in: row.get::<_, i64>("bytes_forwarded_in")? as u64,
        bytes_forwarded_out: row.get::<_, i64>("bytes_forwarded_out")? as u64,
        connects_in: row.get::<_, i64>("connects_in")? as u32,
        connects_out: row.get::<_, i64>("connects_out")? as u32,
    })
}

fn do_get_profile(conn: &Connection, call: &str) -> Result<Option<user::Profile>, StoreError> {
    conn.query_row("SELECT * FROM profiles WHERE call = ?1", params![call], row_to_profile)
        .optional()
        .map_err(|e| StoreError::Database(format!("get_profile({call}): {e}")))
}

fn do_get_or_create(
    conn: &Connection,
    operator: &station::Callsign,
    now: Timestamp,
) -> Result<user::Profile, StoreError> {
    if let Some(p) = do_get_profile(conn, operator.as_str())? {
        return Ok(p);
    }

    let profile = user::Profile::new(operator, now);

    upsert_profile(conn, &profile)?;
    Ok(profile)
}

fn upsert_profile(conn: &Connection, p: &user::Profile) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO profiles (\
            call, name, homebbs, qth, zip, expert, page_len, \
            last_listed, last_connected, created, \
            msgs_received_p, msgs_received_b, msgs_received_t, msgs_received_all, \
            msgs_sent_p, msgs_sent_b, msgs_sent_t, msgs_sent_all, \
            msgs_rejected_in_p, msgs_rejected_in_b, msgs_rejected_in_t, msgs_rejected_in_all, \
            msgs_rejected_out_p, msgs_rejected_out_b, msgs_rejected_out_t, msgs_rejected_out_all, \
            bytes_forwarded_in, bytes_forwarded_out, connects_in, connects_out\
        ) VALUES (\
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, \
            ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, \
            ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, \
            ?28, ?29, ?30\
        ) ON CONFLICT(call) DO UPDATE SET \
            name = excluded.name, homebbs = excluded.homebbs, qth = excluded.qth, \
            zip = excluded.zip, \
            expert = excluded.expert, page_len = excluded.page_len, \
            last_listed = excluded.last_listed, last_connected = excluded.last_connected, \
            created = excluded.created, \
            msgs_received_p = excluded.msgs_received_p, \
            msgs_received_b = excluded.msgs_received_b, \
            msgs_received_t = excluded.msgs_received_t, \
            msgs_received_all = excluded.msgs_received_all, \
            msgs_sent_p = excluded.msgs_sent_p, msgs_sent_b = excluded.msgs_sent_b, \
            msgs_sent_t = excluded.msgs_sent_t, msgs_sent_all = excluded.msgs_sent_all, \
            msgs_rejected_in_p = excluded.msgs_rejected_in_p, \
            msgs_rejected_in_b = excluded.msgs_rejected_in_b, \
            msgs_rejected_in_t = excluded.msgs_rejected_in_t, \
            msgs_rejected_in_all = excluded.msgs_rejected_in_all, \
            msgs_rejected_out_p = excluded.msgs_rejected_out_p, \
            msgs_rejected_out_b = excluded.msgs_rejected_out_b, \
            msgs_rejected_out_t = excluded.msgs_rejected_out_t, \
            msgs_rejected_out_all = excluded.msgs_rejected_out_all, \
            bytes_forwarded_in = excluded.bytes_forwarded_in, \
            bytes_forwarded_out = excluded.bytes_forwarded_out, \
            connects_in = excluded.connects_in, connects_out = excluded.connects_out",
        params![
            p.call.as_str(),
            p.name,
            p.homebbs,
            p.qth,
            p.zip,
            p.expert,
            p.page_len as i64,
            p.last_listed as i64,
            p.last_connected.to_string(),
            p.created.to_string(),
            p.msgs_received[0] as i64,
            p.msgs_received[1] as i64,
            p.msgs_received[2] as i64,
            p.msgs_received[3] as i64,
            p.msgs_sent[0] as i64,
            p.msgs_sent[1] as i64,
            p.msgs_sent[2] as i64,
            p.msgs_sent[3] as i64,
            p.msgs_rejected_in[0] as i64,
            p.msgs_rejected_in[1] as i64,
            p.msgs_rejected_in[2] as i64,
            p.msgs_rejected_in[3] as i64,
            p.msgs_rejected_out[0] as i64,
            p.msgs_rejected_out[1] as i64,
            p.msgs_rejected_out[2] as i64,
            p.msgs_rejected_out[3] as i64,
            p.bytes_forwarded_in as i64,
            p.bytes_forwarded_out as i64,
            p.connects_in as i64,
            p.connects_out as i64,
        ],
    )
    .map_err(|e| StoreError::Database(format!("upsert_profile: {e}")))?;
    Ok(())
}

fn do_matching(conn: &Connection, query: &Query) -> Result<Vec<user::Profile>, StoreError> {
    let (clause, value) = query.clause("homebbs", "zip");
    let sql = format!("SELECT * FROM profiles WHERE {clause} ORDER BY call ASC");
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| StoreError::Database(format!("profile matching prepare: {e}")))?;
    let rows = stmt
        .query_map(params![value], row_to_profile)
        .map_err(|e| StoreError::Database(format!("profile matching query: {e}")))?;
    Ok(rows.filter_map(Result::ok).collect())
}

fn do_all_profiles(conn: &Connection) -> Result<Vec<user::Profile>, StoreError> {
    let mut stmt = conn
        .prepare("SELECT * FROM profiles ORDER BY call ASC")
        .map_err(|e| StoreError::Database(format!("all_profiles prepare: {e}")))?;

    let rows = stmt
        .query_map([], row_to_profile)
        .map_err(|e| StoreError::Database(format!("all_profiles query: {e}")))?;

    Ok(rows.filter_map(Result::ok).collect())
}

pub fn seed_station(
    profiles: &Handle,
    operator: &station::Callsign,
    alias: &str,
    locator: &str,
) -> Result<(), StoreError> {
    let mut profile = profiles.get_or_create(operator, Timestamp::now())?;
    if profile.name.is_empty() {
        profile.name = alias.to_owned();
    }
    if profile.homebbs.is_empty() {
        profile.homebbs = operator.to_string();
    }
    if profile.qth.is_empty() {
        profile.qth = locator.to_owned();
    }
    profiles.put(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::who;
    use jiff::Timestamp;

    fn open_memory() -> Handle {
        Handle::open(Path::new(":memory:")).unwrap()
    }

    fn now() -> Timestamp {
        Timestamp::from_second(1_700_000_000).unwrap()
    }

    #[test]
    fn empty_store() {
        let store = open_memory();
        assert_eq!(store.profile_count().unwrap(), 0);
        assert!(store.get(&who("N0CALL")).unwrap().is_none());
    }

    #[test]
    fn get_or_create_creates_profile() {
        let store = open_memory();
        let profile = store.get_or_create(&who("n7lem"), now()).unwrap();
        assert_eq!(profile.call.as_str(), "N7LEM"); // Uppercased.
        assert_eq!(profile.last_connected, now());
        assert_eq!(profile.created, now());
    }

    #[test]
    fn get_or_create_returns_existing() {
        let store = open_memory();
        let first = store.get_or_create(&who("N7LEM"), now()).unwrap();
        let later = Timestamp::from_second(1_800_000_000).unwrap();
        let second = store.get_or_create(&who("N7LEM"), later).unwrap();
        // Should return existing, not overwrite created time.
        assert_eq!(second.created, first.created);
        assert_eq!(store.profile_count().unwrap(), 1);
    }

    #[test]
    fn get_returns_existing() {
        let store = open_memory();
        store.get_or_create(&who("N7LEM"), now()).unwrap();
        let profile = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(profile.call.as_str(), "N7LEM");
    }

    #[test]
    fn get_returns_none_for_missing() {
        let store = open_memory();
        assert!(store.get(&who("NOBODY")).unwrap().is_none());
    }

    #[test]
    fn put_updates_profile() {
        let store = open_memory();
        let mut profile = store.get_or_create(&who("N7LEM"), now()).unwrap();
        profile.name = "Dan".to_string();
        profile.homebbs = "W1AW".to_string();
        profile.qth = "CT".to_string();
        profile.zip = "06117".to_string();
        store.put(profile).unwrap();

        let loaded = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(loaded.name, "Dan");
        assert_eq!(loaded.homebbs, "W1AW");
        assert_eq!(loaded.qth, "CT");
        assert_eq!(loaded.zip, "06117");
    }

    #[test]
    fn profile_count_after_inserts() {
        let store = open_memory();
        store.get_or_create(&who("N7LEM"), now()).unwrap();
        store.get_or_create(&who("W1AW"), now()).unwrap();
        assert_eq!(store.profile_count().unwrap(), 2);
    }

    #[test]
    fn all_profiles_sorted_by_call() {
        let store = open_memory();
        store.get_or_create(&who("W1AW"), now()).unwrap();
        store.get_or_create(&who("N7LEM"), now()).unwrap();
        let all = store.all_profiles().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].call.as_str(), "N7LEM");
        assert_eq!(all[1].call.as_str(), "W1AW");
    }

    // ── record_login ─────────────────────────────────────────

    #[test]
    fn record_login_creates_and_updates() {
        let store = open_memory();
        store.record_login(&who("N7LEM"), now()).unwrap();

        let profile = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(profile.connects_in, 1);
        assert_eq!(profile.last_connected, now());
    }

    #[test]
    fn record_login_increments_counter() {
        let store = open_memory();
        store.record_login(&who("N7LEM"), now()).unwrap();
        let later = Timestamp::from_second(1_800_000_000).unwrap();
        store.record_login(&who("N7LEM"), later).unwrap();

        let profile = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(profile.connects_in, 2);
        assert_eq!(profile.last_connected, later);
    }

    // ── lookup_homebbs ───────────────────────────────────────

    #[test]
    fn lookup_homebbs_returns_set_value() {
        let store = open_memory();
        let mut profile = store.get_or_create(&who("N7LEM"), now()).unwrap();
        profile.homebbs = "W1AW".to_string();
        store.put(profile).unwrap();

        assert_eq!(store.lookup_homebbs(&who("N7LEM")).unwrap(), Some("W1AW".into()));
    }

    #[test]
    fn lookup_homebbs_empty_returns_none() {
        let store = open_memory();
        store.get_or_create(&who("N7LEM"), now()).unwrap();
        assert!(store.lookup_homebbs(&who("N7LEM")).unwrap().is_none());
    }

    #[test]
    fn lookup_homebbs_unknown_call() {
        let store = open_memory();
        assert!(store.lookup_homebbs(&who("NOBODY")).unwrap().is_none());
    }

    // ── put preserves counters ───────────────────────────────

    #[test]
    fn put_preserves_msg_counters() {
        let store = open_memory();
        let mut profile = store.get_or_create(&who("N7LEM"), now()).unwrap();
        profile.msgs_received = [10, 20, 30, 60];
        profile.msgs_sent = [5, 10, 15, 30];
        profile.bytes_forwarded_in = 1024;
        profile.bytes_forwarded_out = 2048;
        store.put(profile).unwrap();

        let loaded = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(loaded.msgs_received, [10, 20, 30, 60]);
        assert_eq!(loaded.msgs_sent, [5, 10, 15, 30]);
        assert_eq!(loaded.bytes_forwarded_in, 1024);
        assert_eq!(loaded.bytes_forwarded_out, 2048);
    }
}
