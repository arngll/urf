// SPDX-License-Identifier: ISC

//! What the SQLite stores share: the actor that owns a connection, the
//! error a store returns, and the location of a store's database file.

pub mod actor;
pub mod error;
mod octets;
#[cfg(any(test, feature = "test-util"))]
pub mod testing;

pub use error::StoreError;
pub use octets::Octets;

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

pub fn opened<T>(
    opening: std::thread::ScopedJoinHandle<'_, Result<T, StoreError>>,
) -> Result<T, StoreError> {
    opening.join().unwrap_or_else(|panicked| std::panic::resume_unwind(panicked))
}

/// Parse a timestamp from the database.
///
/// Accepts RFC 3339 / ISO 8601 strings.
/// Anything else is a corrupt row.
pub fn parse_db_timestamp(s: &str) -> rusqlite::Result<Timestamp> {
    s.parse().map_err(|_| error::corrupt(format!("malformed timestamp in database: {s:?}")))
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
