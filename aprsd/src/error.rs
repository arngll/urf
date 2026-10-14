// SPDX-License-Identifier: ISC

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
    #[error(transparent)]
    Fault(#[from] urf::types::aprs::Fault),
}
