// SPDX-License-Identifier: MIT

//! SQLite-backed stores for noded.
//!
//! Each sub-module provides a SQLite `Handle` for a particular storage
//! concern, over the [`actor::DbActor`] closure-dispatch pattern.
//!
//! All stores own a [`rusqlite::Connection`] on a dedicated OS thread.

pub(crate) mod actor;
pub(crate) mod error;
pub mod hadr;
pub(crate) mod message;
pub mod mheard;
pub mod profile;
pub(crate) mod schema;
pub mod wp;

pub(crate) use error::StoreError;

use crate::types::station;
use jiff::Timestamp;
use winnow::ascii::dec_int;
use winnow::error::ContextError;
use winnow::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Query {
    HomeBbs(String),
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

/// Where the database called `name` lives under the station's
/// storage, the directory made if it is not there; `:memory:` for
/// a station that keeps nothing.
pub fn db_path(config: &station::Config, name: &str) -> Result<std::path::PathBuf, StoreError> {
    if config.storage.sqlite_data_dir == std::path::Path::new(":memory:") {
        return Ok(std::path::PathBuf::from(":memory:"));
    }
    let dir = &config.storage.sqlite_data_dir;
    std::fs::create_dir_all(dir)?;
    Ok(dir.join(name))
}

/// The station's data stores, each a cloneable handle on a channel
/// to its own [`actor::DbActor`] thread.
#[derive(Clone)]
pub struct Stores {
    pub profiles: profile::Handle,
    pub wp: wp::Handle,
    pub hadr: hadr::Handle,
    pub mheard: mheard::Handle,
    pub messages: message::Handle,
}

/// Open all station-level data stores.
pub fn open_stores(config: &station::Config) -> Result<Stores, StoreError> {
    let profiles = profile::Handle::open(&db_path(config, "profiles_node.db")?)?;
    let wp_enabled = config.mail().is_some_and(|m| m.wp_enabled);
    let wp = wp::Handle::open(&db_path(config, "wp.db")?, wp_enabled)?;
    let hadr = hadr::Handle::open(&db_path(config, "hadr.db")?)?;
    let keep = config
        .services
        .as_ref()
        .and_then(|services| services.heard.as_ref())
        .map_or(mheard::KEEP, |heard| heard.keep);
    let mheard = mheard::Handle::open(&db_path(config, "mheard.db")?, keep)?;
    let messages = message::Handle::open(&db_path(config, "messages.db")?)?;
    Ok(Stores { profiles, wp, hadr, mheard, messages })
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
