// SPDX-License-Identifier: ISC

//! SQLite-backed stores for noded.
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

/// Where the database called `name` lives under the station's
/// storage, the directory made if it is not there; `:memory:` for
/// a station that keeps nothing.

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
pub fn open_stores(config: &station::Config) -> Result<Stores, StoreError> {
    let profiles = profile::Handle::open(&db_path(config, "profiles_node.db")?)?;
    let wp = wp::Handle::open(&db_path(config, "wp.db")?)?;
    let hadr = hadr::Handle::open(&db_path(config, "hadr.db")?)?;
    let keep = config
        .services
        .as_ref()
        .and_then(|services| services.heard.as_ref())
        .map_or(mheard::KEEP, |heard| heard.keep);
    let mheard = mheard::Handle::open(&db_path(config, "mheard.db")?, keep)?;
    let messages = message::Handle::open(&db_path(config, "messages.db")?, &config.station.id)?;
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
