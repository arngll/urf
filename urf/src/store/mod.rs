// SPDX-License-Identifier: ISC

//! What the SQLite stores share: the actor that owns a connection, the
//! error a store returns, the schema versioning, and the location of a
//! store's database file.

pub mod actor;
pub mod error;
pub mod mheard;
pub mod profile;
pub mod schema;
pub mod wp;

#[cfg(test)]
mod processes_tests;

pub use error::StoreError;

/// The path of the database called `name` in the directory `dir`, or
/// `:memory:` if the station keeps its databases in memory.  The directory
/// is created if it does not exist.
pub fn db_path(dir: &std::path::Path, name: &str) -> Result<std::path::PathBuf, StoreError> {
    if dir == std::path::Path::new(":memory:") {
        return Ok(dir.to_owned());
    }
    std::fs::create_dir_all(dir)?;
    Ok(dir.join(name))
}

use jiff::Timestamp;
use winnow::ascii::dec_int;
use winnow::error::ContextError;
use winnow::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    HomeBbs(crate::types::message::At),
    Area(String),
    Zip(String),
}

impl Query {
    fn clause(&self, homebbs: &str, zip: &str) -> (String, &str) {
        match self {
            Self::HomeBbs(call) => (
                format!("({homebbs} = ?1 COLLATE NOCASE OR {homebbs} LIKE ?1 || '.%')"),
                call.as_str(),
            ),
            Self::Area(area) => (
                format!("({homebbs} = ?1 COLLATE NOCASE OR {homebbs} LIKE '%.' || ?1)"),
                area.as_str(),
            ),
            Self::Zip(code) => (format!("{zip} = ?1 COLLATE NOCASE"), code.as_str()),
        }
    }
}

/// The station's data stores, each a cloneable handle on a channel to a
/// [`DbActor`](crate::store::actor::DbActor) thread.
#[derive(Clone)]
pub struct Stores {
    pub profiles: profile::Handle,
    pub wp: wp::Handle,
    pub mheard: mheard::Handle,
}

/// Open all station-level data stores.
pub fn open_stores(config: &crate::config::Config) -> Result<Stores, StoreError> {
    let paths = Paths {
        profiles: db_path(&config.storage.sqlite_data_dir, "profiles_node.db")?,
        mheard: db_path(&config.storage.sqlite_data_dir, "mheard.db")?,
    };
    let keep = config
        .services
        .as_ref()
        .and_then(|services| services.heard.as_ref())
        .map_or(mheard::KEEP, |heard| heard.keep);
    std::thread::scope(|scope| open_each(scope, &paths, keep))
}

struct Paths {
    profiles: std::path::PathBuf,
    mheard: std::path::PathBuf,
}

fn open_each<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    paths: &'env Paths,
    keep: usize,
) -> Result<Stores, StoreError> {
    let profiles = scope.spawn(move || profile::Handle::open(&paths.profiles));
    let mheard = scope.spawn(move || mheard::Handle::open(&paths.mheard, keep));
    let profiles = opened(profiles)?;
    Ok(Stores { wp: profiles.white_pages(), profiles, mheard: opened(mheard)? })
}

pub fn opened<T>(
    opening: std::thread::ScopedJoinHandle<'_, Result<T, StoreError>>,
) -> Result<T, StoreError> {
    opening.join().unwrap_or_else(|panicked| std::panic::resume_unwind(panicked))
}

/// Parse a timestamp from the database.
///
/// Accepts RFC 3339 / ISO 8601 strings, and a Unix epoch integer
/// from a database that pre-dates the string-timestamp schema.
/// Anything else is a corrupt row.
pub fn parse_db_timestamp(s: &str) -> rusqlite::Result<Timestamp> {
    if let Ok(ts) = s.parse::<Timestamp>() {
        return Ok(ts);
    }
    dec_int::<_, i64, ContextError>
        .parse(s)
        .ok()
        .and_then(|secs| Timestamp::from_second(secs).ok())
        .ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                format!("malformed timestamp in database: {s:?}").into(),
            )
        })
}

pub fn db_timestamp(at: Timestamp) -> String {
    jiff::fmt::temporal::DateTimePrinter::new().precision(Some(9)).timestamp_to_string(&at)
}

pub fn column_usize(n: i64) -> rusqlite::Result<usize> {
    usize::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, n))
}

pub fn param_usize(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_lives_in_the_storage_directory_which_is_made_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("data");
        assert_eq!(db_path(&storage, "mail.db").unwrap(), storage.join("mail.db"));
        assert!(storage.is_dir());
    }

    #[test]
    fn a_station_that_keeps_nothing_keeps_its_stores_in_memory() {
        let path = db_path(std::path::Path::new(":memory:"), "mail.db").unwrap();
        assert_eq!(path, std::path::PathBuf::from(":memory:"));
    }
}

#[cfg(test)]
mod opening_tests {
    fn in_directory(dir: &std::path::Path) -> crate::config::Config {
        let mut config = crate::test_util::test_config();
        config.storage.sqlite_data_dir = dir.to_path_buf();
        config
    }

    #[test]
    fn every_store_opens_in_a_fresh_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("db");
        let stores = super::open_stores(&in_directory(&data)).unwrap();
        let mut made: Vec<String> = std::fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".db"))
            .collect();
        made.sort();
        assert_eq!(made, ["mheard.db", "profiles_node.db"]);
        assert_eq!(stores.profiles.all_profiles().unwrap(), []);
    }

    #[test]
    fn a_store_that_cannot_be_opened_fails_the_opening() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("profiles_node.db")).unwrap();
        assert!(super::open_stores(&in_directory(dir.path())).is_err());
    }
}
