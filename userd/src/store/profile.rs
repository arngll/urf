// SPDX-License-Identifier: ISC

//! SQLite-backed user profile store.
//!
//! Uses [`DbActor`] to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.

use std::path::Path;
use urf::store::actor::Reader;
use urf::store::column_usize;

use urf::types::user;

use urf::types::message;

use urf::types::netrom;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};
use urf::types::station;

use urf::store::error::StoreError;
use urf::store::parse_db_timestamp;
use urf::types::user::Query;

use crate::store::schema;
use urf::store::actor::DbActor;

/// Handle to the SQLite profile store.
#[derive(Clone)]
pub struct Handle {
    db: DbActor,
}

impl Handle {
    /// Open a profile store backed by SQLite at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let db = DbActor::open(path, schema::PROFILE_SCHEMA, "profile-store")?;
        db.write(|tx| {
            tx.execute_batch(schema::WP_SCHEMA)?;
            tx.execute_batch(schema::NUMBERS_SCHEMA)
        })?;
        Ok(Self { db })
    }

    pub fn white_pages(&self) -> crate::store::wp::Handle {
        crate::store::wp::Handle::on(self.db.clone())
    }

    pub(in crate::store) fn numbers(&self) -> crate::store::numbers::Handle {
        crate::store::numbers::Handle::on(self.db.clone())
    }
}

impl Handle {
    /// Insert or update a profile.
    pub fn put(&self, profile: user::Profile) -> Result<(), StoreError> {
        self.db.write(move |conn| upsert_profile(conn, &profile))
    }

    /// Retrieve the profile for `operator`, creating a default if absent.
    pub fn get_or_create(
        &self,
        operator: &station::Callsign,
        now: Timestamp,
    ) -> Result<user::Profile, StoreError> {
        let operator = *operator;
        self.db.write(move |conn| do_get_or_create(conn, &operator, now))
    }

    /// Record a login event for `operator` (creates the profile if missing).
    pub fn record_login(
        &self,
        operator: &station::Callsign,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let operator = *operator;
        self.db.write(move |conn| {
            let call = operator.as_str();
            do_get_or_create(conn, &operator, now)?;
            conn.prepare_cached(
                "UPDATE profiles SET last_connected = ?1, connects_in = MIN(connects_in + 1, ?3) \
                 WHERE call = ?2",
            )?
            .execute(params![urf::store::db_timestamp(now), call, u32::MAX])?;
            Ok::<(), StoreError>(())
        })
    }

    /// Retrieve the profile for `operator`, if it exists.
    pub fn get(&self, operator: &station::Callsign) -> Result<Option<user::Profile>, StoreError> {
        let call = operator.to_string();
        self.db.read(move |conn| do_get_profile(conn, &call))
    }

    /// Return the total number of stored profiles.
    pub fn profile_count(&self) -> Result<usize, StoreError> {
        self.db.read(|conn| {
            conn.prepare_cached("SELECT COUNT(*) FROM profiles")?
                .query_row([], |row| row.get::<_, i64>(0).and_then(column_usize))
        })
    }

    /// Return all stored profiles.
    pub fn all_profiles(&self) -> Result<Vec<user::Profile>, StoreError> {
        self.db.read(do_all_profiles)
    }

    /// Look up the home BBS for a callsign.
    pub fn lookup_homebbs(
        &self,
        operator: &station::Callsign,
    ) -> Result<Option<message::At>, StoreError> {
        self.get(operator).map(|profile| profile.and_then(|profile| profile.homebbs))
    }

    pub fn known_by(&self, query: &Query) -> Result<Vec<user::Known>, StoreError> {
        let query = query.clone();
        self.db.read(move |conn| do_known_by(conn, &query))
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
        homebbs: message::At::new(&row.get::<_, String>("homebbs")?),
        qth: row.get("qth")?,
        zip: row.get("zip")?,
        expert: row.get("expert")?,
        page_len: row.get("page_len")?,
        last_listed: message::Id(row.get("last_listed")?),
        last_connected: match row.get::<_, String>("last_connected")?.as_str() {
            "" => None,
            at => Some(parse_db_timestamp(at)?),
        },
        created: parse_db_timestamp(&row.get::<_, String>("created")?)?,
        connects_in: row.get("connects_in")?,
    })
}

fn do_get_profile(conn: &Reader<'_>, call: &str) -> rusqlite::Result<Option<user::Profile>> {
    conn.prepare_cached("SELECT * FROM profiles WHERE call = ?1")?
        .query_row(params![call], row_to_profile)
        .optional()
}

fn do_get_or_create(
    conn: &Transaction<'_>,
    operator: &station::Callsign,
    now: Timestamp,
) -> Result<user::Profile, StoreError> {
    if let Some(p) = do_get_profile(&Reader::of(conn), operator.as_str())? {
        return Ok(p);
    }

    let profile = user::Profile::new(operator, now);

    upsert_profile(conn, &profile)?;
    Ok(profile)
}

fn upsert_profile(conn: &Transaction<'_>, p: &user::Profile) -> Result<(), StoreError> {
    conn.prepare_cached(
        "INSERT INTO profiles (\
            call, name, homebbs, qth, zip, expert, page_len, \
            last_listed, last_connected, created, connects_in\
        ) VALUES (\
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11\
        ) ON CONFLICT(call) DO UPDATE SET \
            name = excluded.name, homebbs = excluded.homebbs, qth = excluded.qth, \
            zip = excluded.zip, \
            expert = excluded.expert, page_len = excluded.page_len, \
            last_listed = excluded.last_listed, last_connected = excluded.last_connected, \
            created = excluded.created, connects_in = excluded.connects_in",
    )?
    .execute(params![
        p.call.as_str(),
        p.name,
        p.homebbs.as_deref().unwrap_or_default(),
        p.qth,
        p.zip,
        p.expert,
        i64::from(p.page_len),
        i64::from(p.last_listed.0),
        p.last_connected.map_or_else(String::new, |at| at.to_string()),
        urf::store::db_timestamp(p.created),
        i64::from(p.connects_in),
    ])?;
    Ok(())
}

fn clause<'a>(query: &'a Query, homebbs: &str, zip: &str) -> (String, &'a str) {
    match query {
        Query::HomeBbs(call) => {
            (format!("({homebbs} = ?1 COLLATE NOCASE OR {homebbs} LIKE ?1 || '.%')"), call.as_str())
        }
        Query::Area(area) => {
            (format!("({homebbs} = ?1 COLLATE NOCASE OR {homebbs} LIKE '%.' || ?1)"), area.as_str())
        }
        Query::Zip(code) => (format!("{zip} = ?1 COLLATE NOCASE"), code.as_str()),
    }
}

fn do_known_by(conn: &Reader<'_>, query: &Query) -> Result<Vec<user::Known>, StoreError> {
    let (profiled, value) = clause(query, "homebbs", "zip");
    let (heard, _) = clause(query, "first_homebbs", "first_zip");
    let sql = format!(
        "SELECT call, name, homebbs, qth, zip, 0 FROM profiles WHERE {profiled} \
         UNION ALL \
         SELECT callsign, name, first_homebbs, first_qth, first_zip, 1 FROM wp_records \
         WHERE {heard} AND callsign NOT IN (SELECT call FROM profiles WHERE {profiled}) \
         ORDER BY 1"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![value], row_to_known)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn row_to_known(row: &rusqlite::Row<'_>) -> rusqlite::Result<user::Known> {
    let call: String = row.get(0)?;
    let call = station::Callsign::new(&call)
        .map_err(|e| urf::store::error::corrupt(format!("callsign {call:?}: {e}")))?;
    Ok(user::Known {
        call,
        name: row.get(1)?,
        homebbs: message::At::new(&row.get::<_, String>(2)?),
        qth: row.get(3)?,
        zip: row.get(4)?,
        source: if row.get::<_, bool>(5)? {
            user::Source::WhitePages
        } else {
            user::Source::Profile
        },
    })
}

fn do_all_profiles(conn: &Reader<'_>) -> Result<Vec<user::Profile>, StoreError> {
    let mut stmt = conn.prepare_cached("SELECT * FROM profiles ORDER BY call ASC")?;

    let rows = stmt.query_map([], row_to_profile)?;

    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub fn seed_station(
    profiles: &Handle,
    operator: &station::Callsign,
    alias: Option<&netrom::Alias>,
    locator: &str,
    now: Timestamp,
) -> Result<(), StoreError> {
    let mut profile = profiles.get_or_create(operator, now)?;
    if profile.name.is_empty()
        && let Some(alias) = alias
    {
        profile.name = alias.to_string();
    }
    if profile.homebbs.is_none() {
        profile.homebbs = Some(operator.into());
    }
    if profile.qth.is_empty() {
        profile.qth = locator.to_owned();
    }
    profiles.put(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use urf::types::station::testing::who;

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
    fn seeding_the_station_fills_only_what_the_operator_left_empty() {
        let store = open_memory();
        let alias = urf::types::netrom::Alias::parse("LEMHUB").unwrap();
        seed_station(&store, &who("N7LEM"), Some(&alias), "CN85", now()).unwrap();
        let seeded = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(seeded.created, now());
        assert_eq!(
            (
                seeded.name.as_str(),
                seeded.homebbs.as_deref().unwrap_or_default(),
                seeded.qth.as_str()
            ),
            ("LEMHUB", "N7LEM", "CN85")
        );

        let mut edited = seeded;
        edited.name = "Hiram".to_owned();
        edited.qth = String::new();
        store.put(edited).unwrap();
        seed_station(&store, &who("N7LEM"), None, "CN87", now()).unwrap();
        let seeded = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(
            (
                seeded.name.as_str(),
                seeded.homebbs.as_deref().unwrap_or_default(),
                seeded.qth.as_str()
            ),
            ("Hiram", "N7LEM", "CN87")
        );
    }

    #[test]
    fn get_or_create_creates_profile() {
        let store = open_memory();
        let profile = store.get_or_create(&who("n7lem"), now()).unwrap();
        assert_eq!(profile.call.as_str(), "N7LEM"); // Uppercased.
        assert_eq!(profile.last_connected, None, "a profile created is not one connected");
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
        profile.homebbs = message::At::new("W1AW");
        profile.qth = "CT".to_string();
        profile.zip = "06117".to_string();
        store.put(profile).unwrap();

        let loaded = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(loaded.name, "Dan");
        assert_eq!(loaded.homebbs, message::At::new("W1AW"));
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
        assert_eq!(profile.last_connected, Some(now()));
    }

    #[test]
    fn record_login_increments_counter() {
        let store = open_memory();
        store.record_login(&who("N7LEM"), now()).unwrap();
        let later = Timestamp::from_second(1_800_000_000).unwrap();
        store.record_login(&who("N7LEM"), later).unwrap();

        let profile = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(profile.connects_in, 2);
        assert_eq!(profile.last_connected, Some(later));
    }

    // ── lookup_homebbs ───────────────────────────────────────

    #[test]
    fn lookup_homebbs_returns_set_value() {
        let store = open_memory();
        let mut profile = store.get_or_create(&who("N7LEM"), now()).unwrap();
        profile.homebbs = message::At::new("W1AW");
        store.put(profile).unwrap();

        assert_eq!(store.lookup_homebbs(&who("N7LEM")).unwrap(), message::At::new("W1AW"));
    }

    #[test]
    fn stored_homebbs_normalizes_and_clears_as_an_empty_column() {
        let store = open_memory();
        store.get_or_create(&who("N7LEM"), now()).unwrap();
        store
            .db
            .write(|conn| conn.execute("UPDATE profiles SET homebbs = 'w1aw.ct.usa.noam'", []))
            .unwrap();
        assert_eq!(
            store.lookup_homebbs(&who("N7LEM")).unwrap().as_deref(),
            Some("W1AW.CT.USA.NOAM")
        );
        let mut profile = store.get(&who("N7LEM")).unwrap().unwrap();
        profile.homebbs = None;
        store.put(profile).unwrap();
        let stored: String = store
            .db
            .read(|conn| conn.query_row("SELECT homebbs FROM profiles", [], |row| row.get(0)))
            .unwrap();
        assert_eq!(stored, "");
        assert_eq!(store.lookup_homebbs(&who("N7LEM")).unwrap(), None);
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

    #[test]
    fn a_station_is_known_by_its_profile_and_else_by_the_white_pages() {
        let store = open_memory();
        let wp = store.white_pages();
        let profile = |call: &str, name: &str, homebbs: &str| {
            let mut profile = user::Profile::new(&who(call), now());
            profile.name = name.to_owned();
            profile.homebbs = message::At::new(homebbs);
            profile.zip = "06111".to_owned();
            store.put(profile).unwrap();
        };
        let heard = |call: &str, name: &str, homebbs: &str| {
            let info = urf::types::wp::UpdateInfo {
                name: Some(name.to_owned()),
                homebbs: message::At::new(homebbs),
                qth: Some("Newington".to_owned()),
                zip: Some("06111".to_owned()),
            };
            wp.update(&who(call), urf::types::wp::Type::User, &info, now()).unwrap();
        };
        profile("K1ABC", "Ann", "W1AW.CT.USA.NOAM");
        profile("N7LEM", "Hiram", "VK2RZA.NSW.AUS.OC");
        heard("K1ABC", "Not Ann", "W1AW.CT.USA.NOAM");
        heard("N7LEM", "Hiram Percy", "W1AW.CT.USA.NOAM");
        heard("W1XYZ", "Xavier", "W1AW");
        heard("VK2DOT", "Dot", "VK2RZA.NSW.AUS.OC");

        let known = |call: &str, name: &str, homebbs: &str, qth: &str, source| user::Known {
            call: who(call),
            name: name.to_owned(),
            homebbs: message::At::new(homebbs),
            qth: qth.to_owned(),
            zip: "06111".to_owned(),
            source,
        };
        assert_eq!(
            store.known_by(&Query::HomeBbs(message::At::new("w1aw").unwrap())).unwrap(),
            [
                known("K1ABC", "Ann", "W1AW.CT.USA.NOAM", "", user::Source::Profile),
                known(
                    "N7LEM",
                    "Hiram Percy",
                    "W1AW.CT.USA.NOAM",
                    "Newington",
                    user::Source::WhitePages
                ),
                known("W1XYZ", "Xavier", "W1AW", "Newington", user::Source::WhitePages),
            ]
        );
        assert_eq!(
            store.known_by(&Query::Area("OC".into())).unwrap(),
            [
                known("N7LEM", "Hiram", "VK2RZA.NSW.AUS.OC", "", user::Source::Profile),
                known("VK2DOT", "Dot", "VK2RZA.NSW.AUS.OC", "Newington", user::Source::WhitePages),
            ]
        );
        assert_eq!(store.known_by(&Query::Zip("99999".into())).unwrap(), []);
    }
}
