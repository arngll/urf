// SPDX-License-Identifier: ISC

//! What the SQLite stores share: the actor that owns a connection, the
//! error a store returns, the schema versioning, and the location of a
//! store's database file.

pub mod actor;
pub mod error;
pub mod hadr;
pub mod message;
pub mod mheard;
pub mod profile;
pub mod schema;
pub mod wp;

#[cfg(test)]
mod processes_tests;

pub use error::StoreError;

/// The path of the database called `name` under the station's storage, or
/// `:memory:` if the station keeps its databases in memory.  The directory
/// is created if it does not exist.
pub fn db_path(
    config: &crate::config::Config,
    name: &str,
) -> Result<std::path::PathBuf, StoreError> {
    if config.storage.in_memory() {
        return Ok(std::path::PathBuf::from(":memory:"));
    }
    let dir = &config.storage.sqlite_data_dir;
    std::fs::create_dir_all(dir)?;
    Ok(dir.join(name))
}

use crate::types::station;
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
    pub hadr: hadr::Handle,
    pub mheard: mheard::Handle,
    pub messages: message::Handle,
}

/// Open all station-level data stores.
pub fn open_stores(config: &crate::config::Config) -> Result<Stores, StoreError> {
    let paths = Paths {
        profiles: db_path(config, "profiles_node.db")?,
        hadr: db_path(config, "hadr.db")?,
        mheard: db_path(config, "mheard.db")?,
        messages: db_path(config, "messages.db")?,
    };
    let keep = config
        .services
        .as_ref()
        .and_then(|services| services.heard.as_ref())
        .map_or(mheard::KEEP, |heard| heard.keep);
    std::thread::scope(|scope| open_each(scope, &paths, keep, &config.station.id))
}

struct Paths {
    profiles: std::path::PathBuf,
    hadr: std::path::PathBuf,
    mheard: std::path::PathBuf,
    messages: std::path::PathBuf,
}

fn open_each<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    paths: &'env Paths,
    keep: usize,
    id: &station::Id,
) -> Result<Stores, StoreError> {
    let profiles = scope.spawn(move || profile::Handle::open(&paths.profiles));
    let hadr = scope.spawn(move || hadr::Handle::open(&paths.hadr));
    let mheard = scope.spawn(move || mheard::Handle::open(&paths.mheard, keep));
    let messages = message::Handle::open(&paths.messages, id);
    let profiles = opened(profiles)?;
    Ok(Stores {
        wp: profiles.white_pages(),
        profiles,
        hadr: opened(hadr)?,
        mheard: opened(mheard)?,
        messages: messages?,
    })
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
pub(crate) fn parse_db_timestamp(s: &str) -> rusqlite::Result<Timestamp> {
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

pub(crate) fn db_timestamp(at: Timestamp) -> String {
    jiff::fmt::temporal::DateTimePrinter::new().precision(Some(9)).timestamp_to_string(&at)
}

pub(crate) fn column_usize(n: i64) -> rusqlite::Result<usize> {
    usize::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, n))
}

pub(crate) fn column_u64(n: i64) -> rusqlite::Result<u64> {
    u64::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, n))
}

pub(crate) fn param_usize(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

pub(crate) fn param_u64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[cfg(test)]
const TMPFS: &str = "/dev/shm";

#[cfg(test)]
pub(crate) fn tmpfs_dir() -> tempfile::TempDir {
    tempfile::tempdir_in(TMPFS).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StationConfig;
    use crate::types::station;

    fn keeping(storage: &std::path::Path) -> crate::config::Config {
        let mut config =
            crate::config::Config::new(StationConfig::new(station::Id::parse("N7LEM").unwrap()));
        config.storage.sqlite_data_dir = storage.to_owned();
        config
    }

    #[test]
    fn a_store_lives_in_the_storage_directory_which_is_made_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("data");
        assert_eq!(db_path(&keeping(&storage), "mail.db").unwrap(), storage.join("mail.db"));
        assert!(storage.is_dir());
    }

    #[test]
    fn a_model_keeps_its_databases_on_tmpfs() {
        const TMPFS_MAGIC: u32 = 0x0102_1994;
        let dir = tmpfs_dir();
        let on = rustix::fs::statfs(dir.path()).unwrap();
        assert_eq!(u32::try_from(on.f_type).unwrap(), TMPFS_MAGIC);
    }

    #[test]
    fn a_station_that_keeps_nothing_keeps_its_stores_in_memory() {
        let path = db_path(&keeping(std::path::Path::new(":memory:")), "mail.db").unwrap();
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
        assert_eq!(made, ["hadr.db", "messages.db", "mheard.db", "profiles_node.db"]);
        assert_eq!(stores.messages.message_count().unwrap(), 0);
    }

    #[test]
    fn a_store_that_cannot_be_opened_fails_the_opening() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("profiles_node.db")).unwrap();
        assert!(super::open_stores(&in_directory(dir.path())).is_err());
    }
}
