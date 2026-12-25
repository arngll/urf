// SPDX-License-Identifier: ISC

//! Uniform error type for all store operations.

use std::io;

use crate::types::message;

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

    #[error("message {0} not found")]
    NotFound(message::Id),

    #[error("there is no message {0}")]
    NoneAt(message::Name),

    #[error("message {0} is not this user's")]
    NotYours(message::Id),

    #[error("message {0} is not in a state that the request applies to")]
    WrongState(message::Id),

    #[error("message {id} has no attachment {index}")]
    NoAttachment { id: message::Id, index: usize },

    #[error("next id {wanted} is not past the highest id in use, {max}")]
    NextIdTaken { wanted: message::Id, max: message::Id },

    /// A message with this BID is already known.
    #[error("duplicate BID: {0}")]
    DuplicateBid(message::Bid),

    #[error("a message of {size} bytes is larger than the {limit} a message may be")]
    TooLarge { size: usize, limit: usize },

    #[error("messagesd: {0}")]
    Messagesd(String),

    #[error("userd: {0}")]
    Userd(String),
}

pub fn corrupt(what: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, what.into())
}
