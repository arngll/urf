// SPDX-License-Identifier: ISC

//! What every SQLite store runs on: the actor that owns a connection,
//! the error a store returns, the schema versioning, and where a
//! store's database file lives.

pub mod actor;
pub mod error;
pub mod schema;

pub use error::StoreError;

use crate::types::station;

/// Where the database `name` lives for `config`: in memory when the
/// storage says so, otherwise in the SQLite data directory, which is
/// made if it is missing.
pub fn db_path(config: &station::Config, name: &str) -> Result<std::path::PathBuf, StoreError> {
    if config.storage.in_memory() {
        return Ok(std::path::PathBuf::from(":memory:"));
    }
    let dir = &config.storage.sqlite_data_dir;
    std::fs::create_dir_all(dir)?;
    Ok(dir.join(name))
}
