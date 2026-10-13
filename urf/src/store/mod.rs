// SPDX-License-Identifier: ISC

//! What every SQLite store runs on: the actor that owns a connection,
//! the error a store returns, the schema versioning, and where a
//! store's database file lives.

pub mod actor;
pub mod error;
pub mod schema;

pub use error::StoreError;

/// Where the database called `name` lives under the station's
/// storage, the directory made if it is not there; `:memory:` for
/// a station that keeps nothing.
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
    fn a_station_that_keeps_nothing_keeps_its_stores_in_memory() {
        let path = db_path(&keeping(std::path::Path::new(":memory:")), "mail.db").unwrap();
        assert_eq!(path, std::path::PathBuf::from(":memory:"));
    }
}
