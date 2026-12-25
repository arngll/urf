// SPDX-License-Identifier: ISC

//! Uniform error type for all store operations.

use std::io;

/// Uniform error type for all store operations.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// An IO error occurred during a file or network operation.
    #[error("IO error: {0}")]
    Io(#[from] io::Error),

    /// A database-level error (SQLite, etc.).
    #[error("database: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("the store's thread is gone")]
    Gone,

    #[error("messagesd: {0}")]
    Messagesd(String),

    #[error("userd: {0}")]
    Userd(String),
}

pub fn corrupt(what: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, what.into())
}
