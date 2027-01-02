// SPDX-License-Identifier: ISC

//! SQLite-backed user profile store.
//!
//! Uses [`DbActor`] to dispatch SQL operations on a
//! dedicated thread.  The `do_*` helper functions contain the actual SQL logic.

use std::path::Path;
use urf_store::actor::Reader;
use urf_store::{Octets, column_usize};

use bstr::{BString, ByteSlice};
use urf_mail::message;
use urf_mail::octets::one_line;
use userd_client::profile::Query;
use userd_client::{profile, wp};

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params, params_from_iter};
use urf::station;

use urf_store::error::StoreError;
use urf_store::parse_db_timestamp;

use crate::store::schema;
use crate::store::wp::do_update;
use crate::store::{octets, read_hier, read_homebbs, written_homebbs};
use urf_store::actor::{DbActor, Syncs};

/// Handle to the SQLite profile store.
#[derive(Clone)]
pub struct Handle {
    db: DbActor,
}

impl Handle {
    /// Open a profile store backed by SQLite at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let db = DbActor::open(path, &schema::PROFILES_SCHEMA, Syncs::EachCommit, "profile-store")?;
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
    pub fn change(
        &self,
        operator: &station::Callsign,
        change: profile::Change,
        now: Timestamp,
    ) -> Result<(), StoreError> {
        let operator = *operator;
        self.db.write(move |conn| do_change(conn, &operator, change, now))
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
            .execute(params![urf_store::db_timestamp(now), call, u32::MAX])?;
            Ok::<(), StoreError>(())
        })
    }

    /// Retrieve the profile for `operator`, if it exists.
    pub fn get(
        &self,
        operator: &station::Callsign,
    ) -> Result<Option<profile::Profile>, StoreError> {
        let call = operator.to_string();
        self.db.read(move |conn| Ok(do_get_profile(conn, &call)?))
    }

    /// Return the total number of stored profiles.
    pub fn profile_count(&self) -> Result<usize, StoreError> {
        self.db.read(|conn| {
            Ok(conn
                .prepare_cached("SELECT COUNT(*) FROM profiles")?
                .query_row([], |row| row.get::<_, i64>(0).and_then(column_usize))?)
        })
    }

    /// Return all stored profiles.
    pub fn all_profiles(&self) -> Result<Vec<profile::Profile>, StoreError> {
        self.db.read(do_all_profiles)
    }

    /// Look up the home BBS for a callsign.
    pub fn lookup_homebbs(
        &self,
        operator: &station::Callsign,
    ) -> Result<Option<message::At>, StoreError> {
        self.get(operator).map(|profile| profile.and_then(|profile| profile.homebbs))
    }

    pub fn known(
        &self,
        operator: &station::Callsign,
    ) -> Result<Option<profile::Known>, StoreError> {
        let operator = *operator;
        self.db.read(move |conn| Ok(do_known(conn, &operator)?))
    }

    pub fn known_by(&self, query: &Query) -> Result<Vec<profile::Known>, StoreError> {
        let query = query.clone();
        self.db.read(move |conn| do_known_by(conn, &query))
    }
}

// ---------------------------------------------------------------------------
// SQL helpers
// ---------------------------------------------------------------------------

fn row_to_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<profile::Profile> {
    let call: String = row.get("call")?;
    let call = call.parse::<station::Callsign>().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("profile call {call:?}: {e}").into(),
        )
    })?;
    let homebbs = read_homebbs(&call, "homebbs", octets(row, "homebbs")?.as_bstr())?;
    let hier = read_hier(&call, "hier", octets(row, "hier")?.as_bstr())?;
    Ok(profile::Profile {
        call,
        name: octets(row, "name")?,
        homebbs,
        hier,
        qth: octets(row, "qth")?,
        zip: octets(row, "zip")?,
        expert: row.get("expert")?,
        page_len: row.get("page_len")?,
        last_connected: match row.get::<_, String>("last_connected")?.as_str() {
            "" => None,
            at => Some(parse_db_timestamp(at)?),
        },
        created: parse_db_timestamp(&row.get::<_, String>("created")?)?,
        connects_in: row.get("connects_in")?,
    })
}

fn do_get_profile(conn: &Reader<'_>, call: &str) -> rusqlite::Result<Option<profile::Profile>> {
    conn.prepare_cached("SELECT * FROM profiles WHERE call = ?1")?
        .query_row(params![call], row_to_profile)
        .optional()
}

fn do_get_or_create(
    conn: &Transaction<'_>,
    operator: &station::Callsign,
    now: Timestamp,
) -> Result<profile::Profile, StoreError> {
    if let Some(p) = do_get_profile(&Reader::of(conn), operator.as_str())? {
        return Ok(p);
    }

    let profile = profile::Profile::new(operator, now);

    upsert_profile(conn, &profile)?;
    Ok(profile)
}

fn upsert_profile(conn: &Transaction<'_>, p: &profile::Profile) -> Result<(), StoreError> {
    conn.prepare_cached(
        "INSERT INTO profiles (\
            call, name, homebbs, qth, zip, expert, page_len, \
            last_connected, created, connects_in, hier\
        ) VALUES (\
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11\
        ) ON CONFLICT(call) DO UPDATE SET \
            name = excluded.name, homebbs = excluded.homebbs, qth = excluded.qth, \
            zip = excluded.zip, \
            expert = excluded.expert, page_len = excluded.page_len, \
            last_connected = excluded.last_connected, \
            created = excluded.created, connects_in = excluded.connects_in, \
            hier = excluded.hier",
    )?
    .execute(params![
        p.call.as_str(),
        Octets(&p.name),
        written_homebbs(p.homebbs.as_ref()),
        Octets(&p.qth),
        Octets(&p.zip),
        p.expert,
        i64::from(p.page_len),
        p.last_connected.map_or_else(String::new, |at| at.to_string()),
        urf_store::db_timestamp(p.created),
        i64::from(p.connects_in),
        Octets(p.hier.as_deref().unwrap_or_default()),
    ])?;
    Ok(())
}

fn do_change(
    conn: &Transaction<'_>,
    operator: &station::Callsign,
    change: profile::Change,
    now: Timestamp,
) -> Result<(), StoreError> {
    let profile::Change { name, homebbs, hier, qth, zip, page_len, expert } = change;
    let name = name.map(one_line);
    let qth = qth.map(one_line);
    let home_changed = homebbs.is_some() || hier.is_some();
    let anything_offered = name.is_some() || home_changed || qth.is_some() || zip.is_some();

    let old = do_get_or_create(conn, operator, now)?;
    let new = profile::Profile {
        name: name.clone().unwrap_or(old.name),
        homebbs: homebbs.unwrap_or(old.homebbs),
        hier: hier.unwrap_or(old.hier),
        qth: qth.clone().unwrap_or(old.qth),
        zip: zip.clone().unwrap_or(old.zip),
        page_len: page_len.unwrap_or(old.page_len),
        expert: expert.unwrap_or(old.expert),
        ..old
    };
    upsert_profile(conn, &new)?;
    if anything_offered {
        let homebbs = if home_changed { new.home_address().cloned() } else { None };
        let offered = wp::UpdateInfo { name, homebbs, qth, zip };
        do_update(conn, *operator, wp::Type::User, &offered, now)?;
    }
    Ok(())
}

const KNOWN: &str = "\
    SELECT p.call AS call, \
        iif(p.name = '', ifnull(w.name, ''), p.name) AS name, \
        p.name = '' AS name_heard, \
        iif(p.homebbs = '', \
            ifnull(iif(w.first_homebbs = '', w.second_homebbs, w.first_homebbs), ''), \
            p.homebbs) AS homebbs, \
        p.homebbs = '' AS homebbs_heard, \
        p.hier AS hier, \
        iif(p.qth = '', ifnull(w.first_qth, ''), p.qth) AS qth, \
        p.qth = '' AS qth_heard, \
        iif(p.zip = '', ifnull(w.first_zip, ''), p.zip) AS zip, \
        p.zip = '' AS zip_heard \
    FROM profiles p LEFT JOIN wp_records w ON w.callsign = p.call \
    UNION ALL \
    SELECT callsign, name, 1, iif(first_homebbs = '', second_homebbs, first_homebbs), 1, \
        '', first_qth, 1, first_zip, 1 \
    FROM wp_records WHERE callsign NOT IN (SELECT call FROM profiles)";

fn do_known(
    conn: &Reader<'_>,
    operator: &station::Callsign,
) -> rusqlite::Result<Option<profile::Known>> {
    let sql = format!(
        "SELECT * FROM ({KNOWN}) WHERE call = ?1 AND name || homebbs || hier || qth || zip <> ''"
    );
    conn.prepare_cached(&sql)?.query_row(params![operator.as_str()], row_to_known).optional()
}

fn do_known_by(conn: &Reader<'_>, query: &Query) -> Result<Vec<profile::Known>, StoreError> {
    const HOME_BBS: &str = r"(homebbs = ?1 COLLATE NOCASE OR homebbs LIKE ?2 ESCAPE '\'
        OR hier = ?1 COLLATE NOCASE OR hier LIKE ?2 ESCAPE '\')";
    let (matches, values) = match query {
        Query::HomeBbs(at) => {
            (HOME_BBS, vec![at.to_vec(), [like_literal(at).as_slice(), b".%"].concat()])
        }
        Query::Area(area) => {
            (HOME_BBS, vec![area.to_vec(), [b"%.", like_literal(area).as_slice()].concat()])
        }
        Query::Zip(code) => ("zip = ?1 COLLATE NOCASE", vec![code.to_vec()]),
    };
    let sql = format!("SELECT * FROM ({KNOWN}) WHERE {matches} ORDER BY call");
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(params_from_iter(values.into_iter().map(Octets)), row_to_known)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn like_literal(text: &[u8]) -> Vec<u8> {
    text.replace(b"\\", br"\\").replace(b"%", br"\%").replace(b"_", br"\_")
}

fn row_to_known(row: &rusqlite::Row<'_>) -> rusqlite::Result<profile::Known> {
    let call: String = row.get("call")?;
    let call = call
        .parse::<station::Callsign>()
        .map_err(|e| urf_store::error::corrupt(format!("callsign {call:?}: {e}")))?;
    let homebbs = match said(row, "homebbs", "homebbs_heard")? {
        Some(home) => read_homebbs(&call, "homebbs", home.value.as_bstr())?
            .map(|value| profile::Said { value, source: home.source }),
        None => None,
    };
    Ok(profile::Known {
        call,
        name: said(row, "name", "name_heard")?,
        homebbs,
        hier: read_hier(&call, "hier", octets(row, "hier")?.as_bstr())?,
        qth: said(row, "qth", "qth_heard")?,
        zip: said(row, "zip", "zip_heard")?,
    })
}

fn said(
    row: &rusqlite::Row<'_>,
    field: &str,
    heard: &str,
) -> rusqlite::Result<Option<profile::Said<BString>>> {
    let value = octets(row, field)?;
    if value.is_empty() {
        return Ok(None);
    }
    let source =
        if row.get(heard)? { profile::Source::WhitePages } else { profile::Source::Profile };
    Ok(Some(profile::Said { value, source }))
}

fn do_all_profiles(conn: &Reader<'_>) -> Result<Vec<profile::Profile>, StoreError> {
    let mut stmt = conn.prepare_cached("SELECT * FROM profiles ORDER BY call ASC")?;

    let rows = stmt.query_map([], row_to_profile)?;

    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use urf::station::testing::who;
    use urf_mail::ha;

    fn open_memory() -> Handle {
        Handle::open(Path::new(":memory:")).unwrap()
    }

    fn now() -> Timestamp {
        Timestamp::from_second(1_700_000_000).unwrap()
    }

    #[test]
    fn a_store_of_another_schema_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles_node.db");
        drop(Handle::open(&path).unwrap());
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version = 1;")
            .unwrap();

        let refused = Handle::open(&path).map(drop).unwrap_err();

        assert_eq!(
            refused.to_string(),
            format!(
                "{}: the database has schema version 1, and this program needs version 2",
                path.display()
            )
        );
    }

    #[test]
    fn a_store_of_version_1_opens_with_its_profiles_after_the_operators_two_statements() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles_node.db");
        let store = Handle::open(&path).unwrap();
        store.change(&who("KZ2X"), homed(message::At::new("KZ2X.AMPR.ORG")), now()).unwrap();
        let before = store.get(&who("KZ2X")).unwrap();
        drop(store);
        let statements = |sql: &str| {
            rusqlite::Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        };
        statements("ALTER TABLE profiles DROP COLUMN hier; PRAGMA user_version = 1;");
        assert!(Handle::open(&path).is_err());

        statements(
            "ALTER TABLE profiles ADD COLUMN hier TEXT NOT NULL DEFAULT ''; \
             PRAGMA user_version = 2;",
        );

        let store = Handle::open(&path).unwrap();
        assert_eq!(store.get(&who("KZ2X")).unwrap(), before);
        store.change(&who("KZ2X"), placed(ha::Bbs::new("KZ2X.EU")), now()).unwrap();
        assert_eq!(
            store.get(&who("KZ2X")).unwrap().unwrap().hier,
            Some(ha::Bbs::new("KZ2X.EU").unwrap())
        );
    }

    #[test]
    fn empty_store() {
        let store = open_memory();
        assert_eq!(store.profile_count().unwrap(), 0);
        assert!(store.get(&who("N0CALL")).unwrap().is_none());
    }

    fn made(store: &Handle, call: &str) {
        store.change(&who(call), profile::Change::default(), now()).unwrap();
    }

    #[test]
    fn a_change_makes_the_profile_it_does_not_find() {
        let store = open_memory();
        made(&store, "n7lem");
        let profile = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(profile.call.as_str(), "N7LEM"); // Uppercased.
        assert_eq!(profile.last_connected, None, "a profile created is not one connected");
        assert_eq!(profile.created, now());
    }

    #[test]
    fn a_change_keeps_when_the_profile_was_made() {
        let store = open_memory();
        made(&store, "N7LEM");
        let later = Timestamp::from_second(1_800_000_000).unwrap();
        store.change(&who("N7LEM"), profile::Change::default(), later).unwrap();
        assert_eq!(store.get(&who("N7LEM")).unwrap().unwrap().created, now());
        assert_eq!(store.profile_count().unwrap(), 1);
    }

    #[test]
    fn get_returns_none_for_missing() {
        let store = open_memory();
        assert!(store.get(&who("NOBODY")).unwrap().is_none());
    }

    #[test]
    fn a_change_sets_every_field_it_gives() {
        let store = open_memory();
        made(&store, "N7LEM");
        let change = profile::Change {
            name: Some("Dan".into()),
            homebbs: Some(message::At::new("W1AW")),
            hier: Some(ha::Bbs::new("W1AW.CT.USA.NOAM")),
            qth: Some("CT".into()),
            zip: Some("06117".into()),
            page_len: Some(24),
            expert: Some(true),
        };
        store.change(&who("N7LEM"), change, now()).unwrap();

        let loaded = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(loaded.name, "Dan");
        assert_eq!(loaded.homebbs, message::At::new("W1AW"));
        assert_eq!(loaded.hier, ha::Bbs::new("W1AW.CT.USA.NOAM"));
        assert_eq!(loaded.qth, "CT");
        assert_eq!(loaded.zip, "06117");
        assert_eq!(loaded.page_len, 24);
        assert!(loaded.expert);
    }

    #[test]
    fn a_qth_is_kept_as_one_line_in_the_profile_and_in_the_white_pages() {
        let store = open_memory();
        let moved =
            || profile::Change { qth: Some("Seattle\r\nWA".into()), ..profile::Change::default() };
        store.change(&who("N7LEM"), moved(), now()).unwrap();

        assert_eq!(store.get(&who("N7LEM")).unwrap().unwrap().qth, "Seattle  WA");
        let record = store.white_pages().lookup(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(record.first_qth, "Seattle  WA");
        assert_eq!(record.last_modified, Some(now()));

        let later = Timestamp::from_second(1_800_000_000).unwrap();
        store.change(&who("N7LEM"), moved(), later).unwrap();
        let record = store.white_pages().lookup(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(record.last_modified, Some(now()), "the same QTH again is no change");
    }

    #[test]
    fn a_name_is_kept_as_one_line_in_the_profile_and_in_the_white_pages() {
        let store = open_memory();
        let named =
            profile::Change { name: Some("Dan\r\nCross".into()), ..profile::Change::default() };
        store.change(&who("N7LEM"), named, now()).unwrap();

        assert_eq!(store.get(&who("N7LEM")).unwrap().unwrap().name, "Dan  Cross");
        let record = store.white_pages().lookup(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(record.name, "Dan  Cross");
    }

    fn types(store: &Handle, sql: &'static str) -> Vec<String> {
        store
            .db
            .read(move |conn| {
                Ok::<_, StoreError>(conn.query_row(sql, [], |row| {
                    (0..row.as_ref().column_count()).map(|column| row.get(column)).collect()
                })?)
            })
            .unwrap()
    }

    #[test]
    fn what_a_user_said_is_kept_as_text_in_the_profile_and_in_the_white_pages() {
        let store = open_memory();
        let home = message::At::new(b"M\xDCLLER.BY.DEU.EU").unwrap();
        let said = profile::Change {
            name: Some(b"Ren\xE9".into()),
            homebbs: Some(Some(home.clone())),
            qth: Some(b"M\xFCnchen".into()),
            zip: Some(b"\xFC8".into()),
            ..profile::Change::default()
        };
        store.change(&who("N7LEM"), said, now()).unwrap();

        let profile = store.get(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(
            (profile.name, profile.homebbs, profile.qth, profile.zip),
            (b"Ren\xE9".into(), Some(home), b"M\xFCnchen".into(), b"\xFC8".into())
        );
        assert_eq!(
            types(
                &store,
                "SELECT typeof(name), typeof(homebbs), typeof(qth), typeof(zip) FROM profiles"
            ),
            ["text"; 4]
        );
        assert_eq!(
            types(
                &store,
                "SELECT typeof(name), typeof(first_homebbs), typeof(second_homebbs), \
                 typeof(first_qth), typeof(second_qth), typeof(first_zip), typeof(second_zip) \
                 FROM wp_records"
            ),
            ["text"; 7]
        );
    }

    #[test]
    fn a_profile_is_not_changed_when_the_white_pages_cannot_be() {
        let store = open_memory();
        let named =
            |name: &str| profile::Change { name: Some(name.into()), ..profile::Change::default() };
        store.change(&who("N7LEM"), named("Hiram"), now()).unwrap();
        store
            .db
            .write(|conn| {
                Ok::<_, StoreError>(conn.execute("UPDATE wp_records SET wp_type = 'X'", [])?)
            })
            .unwrap();

        let err = store.change(&who("N7LEM"), named("Percy"), now()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "database: Conversion error from type Text at index: 0, wp_type \"X\""
        );
        assert_eq!(store.get(&who("N7LEM")).unwrap().unwrap().name, "Hiram");
    }

    #[test]
    fn no_profile_is_made_when_the_white_pages_cannot_be_changed() {
        let store = open_memory();
        store
            .white_pages()
            .update(
                &who("N7LEM"),
                userd_client::wp::Type::User,
                &userd_client::wp::UpdateInfo::default(),
                now(),
            )
            .unwrap();
        store
            .db
            .write(|conn| {
                Ok::<_, StoreError>(conn.execute("UPDATE wp_records SET wp_type = 'X'", [])?)
            })
            .unwrap();

        let change = profile::Change { qth: Some("CT".into()), ..profile::Change::default() };
        store.change(&who("N7LEM"), change, now()).unwrap_err();
        assert_eq!(store.get(&who("N7LEM")).unwrap(), None);
    }

    #[test]
    fn a_profile_for_a_reserved_name_makes_no_white_pages_record() {
        let store = open_memory();
        let change = profile::Change {
            name: Some("Dan".into()),
            homebbs: Some(message::At::new("W1AW")),
            ..profile::Change::default()
        };
        store.change(&who("SYSOP"), change, now()).unwrap();

        let profile = store.get(&who("SYSOP")).unwrap().unwrap();
        assert_eq!((profile.name, profile.homebbs), ("Dan".into(), message::At::new("W1AW")));
        assert_eq!(store.white_pages().all_records().unwrap(), []);
    }

    #[test]
    fn profile_count_after_inserts() {
        let store = open_memory();
        made(&store, "N7LEM");
        made(&store, "W1AW");
        assert_eq!(store.profile_count().unwrap(), 2);
    }

    #[test]
    fn all_profiles_sorted_by_call() {
        let store = open_memory();
        made(&store, "W1AW");
        made(&store, "N7LEM");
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

    #[test]
    fn a_login_after_the_last_that_can_be_counted_leaves_the_count_as_it_is() {
        let store = open_memory();
        store.record_login(&who("N7LEM"), now()).unwrap();
        store
            .db
            .write(|conn| {
                Ok::<_, StoreError>(
                    conn.execute("UPDATE profiles SET connects_in = 4294967295", [])?,
                )
            })
            .unwrap();
        store.record_login(&who("N7LEM"), now()).unwrap();
        assert_eq!(store.get(&who("N7LEM")).unwrap().unwrap().connects_in, 4_294_967_295);
    }

    // ── lookup_homebbs ───────────────────────────────────────

    fn homed(homebbs: Option<message::At>) -> profile::Change {
        profile::Change { homebbs: Some(homebbs), ..profile::Change::default() }
    }

    #[test]
    fn lookup_homebbs_returns_set_value() {
        let store = open_memory();
        store.change(&who("N7LEM"), homed(message::At::new("W1AW")), now()).unwrap();

        assert_eq!(store.lookup_homebbs(&who("N7LEM")).unwrap(), message::At::new("W1AW"));
    }

    #[test]
    fn stored_homebbs_normalizes_and_clears_as_an_empty_column() {
        let store = open_memory();
        made(&store, "N7LEM");
        store
            .db
            .write(|conn| {
                Ok::<_, StoreError>(
                    conn.execute("UPDATE profiles SET homebbs = 'w1aw.ct.usa.noam'", [])?,
                )
            })
            .unwrap();
        assert_eq!(
            store.lookup_homebbs(&who("N7LEM")).unwrap().as_deref(),
            Some("W1AW.CT.USA.NOAM".into())
        );
        store.change(&who("N7LEM"), homed(None), now()).unwrap();
        let stored: String = store
            .db
            .read(|conn| {
                Ok::<_, StoreError>(
                    conn.query_row("SELECT homebbs FROM profiles", [], |row| row.get(0))?,
                )
            })
            .unwrap();
        assert_eq!(stored, "");
        assert_eq!(store.lookup_homebbs(&who("N7LEM")).unwrap(), None);
    }

    fn placed(address: Option<ha::Bbs>) -> profile::Change {
        profile::Change { hier: Some(address), ..profile::Change::default() }
    }

    #[test]
    fn a_hierarchical_address_is_a_column_of_text_that_is_empty_when_there_is_none() {
        let store = open_memory();
        let column = || types(&store, "SELECT hier, typeof(hier) FROM profiles");
        made(&store, "KZ2X");
        assert_eq!(column(), ["", "text"]);
        let address = ha::Bbs::new("KZ2X.#EMA.MA.USA.NOAM");
        store.change(&who("KZ2X"), placed(address), now()).unwrap();
        assert_eq!(column(), ["KZ2X.#EMA.MA.USA.NOAM", "text"]);
        store.change(&who("KZ2X"), placed(None), now()).unwrap();
        assert_eq!(column(), ["", "text"]);
    }

    fn damage(store: &Handle, sql: &'static str) {
        store.db.write(move |conn| Ok::<_, StoreError>(conn.execute(sql, [])?)).unwrap();
    }

    #[test]
    fn a_stored_home_bbs_that_is_not_one_is_an_error_that_names_the_profile() {
        const DAMAGED: &str = "database: Conversion error from type Text at index: 0, \
                               N7LEM: homebbs: \"W1 AW\" is not a BBS";
        let store = open_memory();
        store.change(&who("N7LEM"), homed(message::At::new("W1AW")), now()).unwrap();
        damage(&store, "UPDATE profiles SET homebbs = 'W1 AW'");

        let n7lem = who("N7LEM");
        assert_eq!(store.get(&n7lem).unwrap_err().to_string(), DAMAGED);
        assert_eq!(store.lookup_homebbs(&n7lem).unwrap_err().to_string(), DAMAGED);
        assert_eq!(store.all_profiles().unwrap_err().to_string(), DAMAGED);
        assert_eq!(store.known(&n7lem).unwrap_err().to_string(), DAMAGED);
    }

    #[test]
    fn a_stored_hierarchical_address_that_is_not_one_is_an_error_that_names_the_profile() {
        const DAMAGED: &str = "database: Conversion error from type Text at index: 0, \
                               KZ2X: hier: \"KZ2X.AMPR.ORG\" is not a hierarchical address";
        let store = open_memory();
        made(&store, "KZ2X");
        damage(&store, "UPDATE profiles SET hier = 'KZ2X.AMPR.ORG'");

        assert_eq!(store.get(&who("KZ2X")).unwrap_err().to_string(), DAMAGED);
        assert_eq!(store.all_profiles().unwrap_err().to_string(), DAMAGED);
        assert_eq!(store.known(&who("KZ2X")).unwrap_err().to_string(), DAMAGED);
    }

    #[test]
    fn what_is_known_from_a_white_pages_record_whose_home_bbs_is_not_one_is_an_error() {
        let store = open_memory();
        heard(&store, "K1ABC", "Ann", "W1AW");
        damage(&store, "UPDATE wp_records SET first_homebbs = 'W1 AW'");

        assert_eq!(
            store.known(&who("K1ABC")).unwrap_err().to_string(),
            "database: Conversion error from type Text at index: 0, \
             K1ABC: homebbs: \"W1 AW\" is not a BBS"
        );
    }

    #[test]
    fn lookup_homebbs_empty_returns_none() {
        let store = open_memory();
        made(&store, "N7LEM");
        assert!(store.lookup_homebbs(&who("N7LEM")).unwrap().is_none());
    }

    #[test]
    fn lookup_homebbs_unknown_call() {
        let store = open_memory();
        assert!(store.lookup_homebbs(&who("NOBODY")).unwrap().is_none());
    }

    fn profiled(store: &Handle, call: &str, name: &str, homebbs: &str) {
        let mut profile = profile::Profile::new(&who(call), now());
        profile.name = name.into();
        profile.homebbs = message::At::new(homebbs);
        profile.zip = "06111".into();
        store.db.write(move |conn| upsert_profile(conn, &profile)).unwrap();
    }

    fn heard(store: &Handle, call: &str, name: &str, homebbs: &str) {
        let info = userd_client::wp::UpdateInfo {
            name: Some(name.into()),
            homebbs: message::At::new(homebbs),
            qth: Some("Newington".into()),
            zip: Some("06111".into()),
        };
        let wp = store.white_pages();
        wp.update(&who(call), userd_client::wp::Type::User, &info, now()).unwrap();
    }

    fn directory() -> Handle {
        let store = open_memory();
        profiled(&store, "K1ABC", "Ann", "W1AW.CT.USA.NOAM");
        profiled(&store, "N7LEM", "Hiram", "VK2RZA.NSW.AUS.OC");
        heard(&store, "K1ABC", "Not Ann", "W1AW.CT.USA.NOAM");
        heard(&store, "N7LEM", "Hiram Percy", "W1AW.CT.USA.NOAM");
        heard(&store, "W1XYZ", "Xavier", "W1AW");
        heard(&store, "VK2DOT", "Dot", "VK2RZA.NSW.AUS.OC");
        store
    }

    fn known(call: &str, name: &str, homebbs: &str, source: profile::Source) -> profile::Known {
        let said = |value: &str| Some(profile::Said { value: value.into(), source });
        profile::Known {
            call: who(call),
            name: said(name),
            homebbs: Some(profile::Said { value: message::At::new(homebbs).unwrap(), source }),
            hier: None,
            qth: Some(profile::Said {
                value: "Newington".into(),
                source: profile::Source::WhitePages,
            }),
            zip: said("06111"),
        }
    }

    #[test]
    fn a_station_is_known_by_its_profile_and_else_by_the_white_pages() {
        let store = directory();
        assert_eq!(
            store.known_by(&Query::HomeBbs(message::At::new("w1aw").unwrap())).unwrap(),
            [
                known("K1ABC", "Ann", "W1AW.CT.USA.NOAM", profile::Source::Profile),
                known("W1XYZ", "Xavier", "W1AW", profile::Source::WhitePages),
            ],
            "N7LEM says another home BBS than the White Pages do"
        );
        assert_eq!(
            store.known_by(&Query::Area("OC".into())).unwrap(),
            [
                known("N7LEM", "Hiram", "VK2RZA.NSW.AUS.OC", profile::Source::Profile),
                known("VK2DOT", "Dot", "VK2RZA.NSW.AUS.OC", profile::Source::WhitePages),
            ]
        );
        assert_eq!(store.known_by(&Query::Zip("99999".into())).unwrap(), []);
    }

    fn found(query: &Query) -> Vec<String> {
        let store = open_memory();
        profiled(&store, "K1ABC", "Ann", "W1AW.CT.USA");
        profiled(&store, "N7LEM", "Hiram", "W%.CT.US%");
        heard(&store, "VK2DOT", "Dot", "W_AW.CT.US_");
        heard(&store, "W1XYZ", "Xavier", "W\\AW.CT.US\\");
        let known = store.known_by(query).unwrap();
        known.into_iter().map(|known| known.call.to_string()).collect()
    }

    #[test]
    fn a_percent_sign_an_underscore_or_a_backslash_in_a_home_bbs_matches_itself() {
        let at = |homebbs: &str| found(&Query::HomeBbs(message::At::new(homebbs).unwrap()));
        assert_eq!(at("W%"), ["N7LEM"]);
        assert_eq!(at("W_AW"), ["VK2DOT"]);
        assert_eq!(at("W\\AW"), ["W1XYZ"]);
        assert_eq!(at("W1AW"), ["K1ABC"]);
    }

    #[test]
    fn a_percent_sign_an_underscore_or_a_backslash_in_an_area_matches_itself() {
        let area = |area: &str| found(&Query::Area(area.into()));
        assert_eq!(area("us%"), ["N7LEM"]);
        assert_eq!(area("US_"), ["VK2DOT"]);
        assert_eq!(area("US\\"), ["W1XYZ"]);
        assert_eq!(area("USA"), ["K1ABC"]);
        assert_eq!(area("%"), [""; 0]);
    }

    #[test]
    fn a_callsign_has_the_answer_that_the_search_for_its_home_bbs_gives_it() {
        let store = directory();
        let n7lem = known("N7LEM", "Hiram", "VK2RZA.NSW.AUS.OC", profile::Source::Profile);
        let vk2dot = known("VK2DOT", "Dot", "VK2RZA.NSW.AUS.OC", profile::Source::WhitePages);
        assert_eq!(store.known(&who("N7LEM")).unwrap(), Some(n7lem.clone()));
        assert_eq!(store.known(&who("VK2DOT")).unwrap(), Some(vk2dot.clone()));
        let vk2rza = message::At::new("VK2RZA").unwrap();
        assert_eq!(store.known_by(&Query::HomeBbs(vk2rza)).unwrap(), [n7lem, vk2dot]);
    }

    #[test]
    fn a_profile_that_says_nothing_leaves_the_callsign_unknown() {
        let store = open_memory();
        made(&store, "N7LEM");
        assert_eq!(store.known(&who("N7LEM")).unwrap(), None);
        assert_eq!(store.known(&who("K1ABC")).unwrap(), None);
    }

    #[test]
    fn a_profile_with_a_name_and_no_home_bbs_has_the_home_bbs_of_the_white_pages() {
        let store = directory();
        store.change(&who("N7LEM"), homed(None), now()).unwrap();
        let found = store.known(&who("N7LEM")).unwrap().unwrap();
        assert_eq!(
            (found.name, found.homebbs),
            (
                Some(profile::Said { value: "Hiram".into(), source: profile::Source::Profile }),
                Some(profile::Said {
                    value: message::At::new("W1AW.CT.USA.NOAM").unwrap(),
                    source: profile::Source::WhitePages
                })
            )
        );
    }
}
