// SPDX-License-Identifier: MIT

//! Store traits and SQLite-backed implementations for noded.
//!
//! Each sub-module defines a `Store` trait for a particular storage concern
//! and provides a concrete SQLite `Handle` implementation.  Auxiliary stores
//! (profiles, WP, BIDs, HADR) use the [`actor::DbActor`] closure-dispatch
//! pattern; the [`message`] store uses a dedicated `Request` enum actor.
//!
//! All stores own a [`rusqlite::Connection`] on a dedicated OS thread.
//!
//! Use the module path to disambiguate: `profile::Store`, `wp::Store`, etc.

pub mod actor;
pub mod error;
pub mod hadr;
pub mod message;
pub mod mheard;
pub mod profile;
pub mod schema;
pub mod wp;

pub use error::StoreError;

use crate::types::station;
use jiff::Timestamp;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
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

/// Open all station-level data stores.
///
/// Returns individual cloneable handles that callers distribute to
/// consumers directly.  Each handle wraps a channel sender to a
/// [`actor::DbActor`] thread.
pub fn db_path(config: &station::Config, name: &str) -> Result<std::path::PathBuf, StoreError> {
    if config.storage.sqlite_data_dir == ":memory:" {
        return Ok(std::path::PathBuf::from(":memory:"));
    }
    let dir = std::path::PathBuf::from(&config.storage.sqlite_data_dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(name))
}

pub fn open_stores(
    config: &station::Config,
) -> Result<(profile::Handle, wp::Handle, hadr::Handle, mheard::Handle, message::Handle), StoreError>
{
    let sqlite_dir = std::path::PathBuf::from(&config.storage.sqlite_data_dir);
    let in_memory = config.storage.sqlite_data_dir == ":memory:";

    let db_path = |name: &str| -> std::path::PathBuf {
        if in_memory { std::path::PathBuf::from(":memory:") } else { sqlite_dir.join(name) }
    };

    if !in_memory {
        std::fs::create_dir_all(&sqlite_dir)?;
    }

    let profiles = profile::Handle::open(&db_path("profiles_node.db"))?;
    let wp_enabled = config.mail().is_some_and(|m| m.wp_enabled);
    let wp = wp::Handle::open(&db_path("wp.db"), wp_enabled)?;
    let hadr = hadr::Handle::open(&db_path("hadr.db"))?;
    let keep = config
        .services
        .as_ref()
        .and_then(|services| services.heard.as_ref())
        .map_or(mheard::KEEP, |heard| heard.keep);
    let mheard = mheard::Handle::open(&db_path("mheard.db"), keep)?;
    let messages = message::Handle::open(&db_path("messages.db"))?;

    Ok((profiles, wp, hadr, mheard, messages))
}

/// Parse a timestamp from the database.
///
/// Accepts RFC 3339 / ISO 8601 strings.  Falls back to parsing as a
/// Unix epoch integer for backward compatibility with databases that
/// pre-date the string-timestamp schema.
pub(crate) fn parse_db_timestamp(s: &str) -> Timestamp {
    s.parse::<Timestamp>().unwrap_or_else(|_| {
        match s.parse::<i64>().ok().and_then(|secs| Timestamp::from_second(secs).ok()) {
            Some(ts) => ts,
            None => {
                log::warn!("Malformed timestamp in database: {s:?}, defaulting to epoch");
                Timestamp::UNIX_EPOCH
            }
        }
    })
}
