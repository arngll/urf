// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Uniform error type for all store operations.

use std::io;

/// Uniform error type for all store operations.
///
/// Used by all store trait implementations to provide a consistent error
/// interface regardless of the underlying backend.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// An IO error occurred during a file or network operation.
    #[error("IO error: {0}")]
    Io(#[from] io::Error),

    /// A logical error in the store operation (authorization, validation, etc.).
    #[error("{0}")]
    Logic(String),

    /// A database-level error (SQLite, etc.).
    #[error("database error: {0}")]
    Database(String),

    /// A message with this BID is already known.
    #[error("duplicate BID: {0}")]
    DuplicateBid(String),
}

impl StoreError {
    /// Create a logic error from a string.
    pub fn logic(msg: impl Into<String>) -> Self {
        Self::Logic(msg.into())
    }
}
