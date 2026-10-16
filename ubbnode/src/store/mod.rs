// SPDX-License-Identifier: ISC

//! SQLite-backed stores for ubbnode.
//!
//! Each sub-module provides a SQLite `Handle` for a particular storage
//! concern, over the [`DbActor`](urf::store::actor::DbActor) closure-dispatch pattern.
//!
//! All stores own a [`rusqlite::Connection`] on a dedicated OS thread.

pub mod hadr;
pub(crate) mod message;
pub mod mheard;
pub mod profile;
pub mod wp;

#[cfg(test)]
mod processes_tests;

use jiff::Timestamp;
use urf::store::{StoreError, db_path};
use urf::types::station;
use winnow::ascii::dec_int;
use winnow::error::ContextError;
use winnow::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Query {
    HomeBbs(urf::types::message::At),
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

/// The station's data stores, each a cloneable handle on a channel
/// to its own [`DbActor`](urf::store::actor::DbActor) thread.
#[derive(Clone)]
pub struct Stores {
    pub profiles: profile::Handle,
    pub wp: wp::Handle,
    pub hadr: hadr::Handle,
    pub mheard: mheard::Handle,
    pub messages: message::Handle,
}

/// Open all station-level data stores.
pub fn open_stores(config: &urf::config::Config) -> Result<Stores, StoreError> {
    let paths = Paths {
        profiles: db_path(config, "profiles_node.db")?,
        wp: db_path(config, "wp.db")?,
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
    wp: std::path::PathBuf,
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
    let wp = scope.spawn(move || wp::Handle::open(&paths.wp));
    let hadr = scope.spawn(move || hadr::Handle::open(&paths.hadr));
    let mheard = scope.spawn(move || mheard::Handle::open(&paths.mheard, keep));
    let messages = message::Handle::open(&paths.messages, id);
    Ok(Stores {
        profiles: opened(profiles)?,
        wp: opened(wp)?,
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

/// Data store handles.
///
/// Application-side grouping shared by the mode factories and
/// [`HttpState`](crate::http::HttpState).
#[derive(Clone)]
pub struct StoreHandles {
    pub messages: message::Handle,
    pub profiles: profile::Handle,
    pub wp: wp::Handle,
    pub hadr: hadr::Handle,
    pub mheard: mheard::Handle,
}

#[cfg(test)]
mod tests {
    fn in_directory(dir: &std::path::Path) -> urf::config::Config {
        let mut config = urf::test_util::test_config();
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
        assert_eq!(made, ["hadr.db", "messages.db", "mheard.db", "profiles_node.db", "wp.db"]);
        assert_eq!(stores.messages.message_count().unwrap(), 0);
    }

    #[test]
    fn a_store_that_cannot_be_opened_fails_the_opening() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("wp.db")).unwrap();
        assert!(super::open_stores(&in_directory(dir.path())).is_err());
    }
}
