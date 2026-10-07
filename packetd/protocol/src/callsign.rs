//! Callsign — the fundamental atom of amateur radio identity.
//!
//! A callsign is 1–6 uppercase ASCII alphanumeric characters,
//! stored right-padded with zero bytes to exactly 6 bytes.
//! The zero-padding is internal storage; wire encoding (shifted ASCII,
//! space-padded) is handled by `station::WireId`.

/// Error returned when a string cannot be parsed as a callsign.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Input was empty.
    #[error("callsign must not be empty")]
    Empty,
    /// Input exceeded 6 characters.
    #[error("callsign must not exceed 6 characters")]
    TooLong,
    /// Input contained a character outside `[A-Z0-9]`.
    #[error("invalid callsign character: {0:?}")]
    InvalidChar(char),
}

pub use urf::types::station::Callsign;
