// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS error types.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("data too short for {0}")]
    TooShort(&'static str),
    #[error("invalid position: {0}")]
    InvalidPosition(&'static str),
    #[error("invalid MIC-E: {0}")]
    InvalidMicE(&'static str),
    #[error("invalid message: {0}")]
    InvalidMessage(&'static str),
    #[error("invalid object: {0}")]
    InvalidObject(&'static str),
}
