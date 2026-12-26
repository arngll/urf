// SPDX-License-Identifier: ISC

//! Uniform error type for all store operations.

use std::io;
use std::path::PathBuf;

/// Uniform error type for all store operations.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// An IO error occurred during a file or network operation.
    #[error("IO error: {0}")]
    Io(#[from] io::Error),

    /// A database-level error (SQLite, etc.).
    #[error("database: {0}")]
    Database(#[from] rusqlite::Error),

    #[error(
        "{}: the database has schema version {found}, and this program needs version {wanted}",
        .database.display()
    )]
    SchemaVersion { database: PathBuf, found: i32, wanted: i32 },

    #[error("the store's thread is gone")]
    Gone,
}

pub fn corrupt(what: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, what.into())
}
