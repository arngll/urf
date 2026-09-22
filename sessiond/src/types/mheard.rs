// SPDX-License-Identifier: MIT

//! MHeard (heard stations) domain types.
//!
//! An [`Entry`] records a station heard on a given port, including the
//! packet count, last-heard timestamp, optional digipeater path, and
//! metadata from the driver (mode, frequency, locator).
//!
//! The [`Mode`] field matches LinBPQ's `MHDIGI` field semantics —
//! it discriminates how the station was heard, not whether digis
//! were used.

use jiff::Timestamp;

use crate::types::station;

/// How a station was heard.
///
/// Matches LinBPQ's `UpdateMH` mode parameter.  Used as part of
/// the entry key — the same station can appear multiple times
/// with different modes (e.g., heard via packet and connected).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Connected session (`+` in LinBPQ).
    Connected,
    /// Heard on frequency — session-oriented drivers (`!` in LinBPQ).
    Heard,
    /// Packet / AX.25 frame (`.` in LinBPQ).
    Packet,
    /// Monitor only — no connection attempted (` ` in LinBPQ).
    Monitor,
}

impl Mode {
    /// Single-character code matching LinBPQ's display format.
    pub(crate) fn as_char(self) -> char {
        match self {
            Self::Connected => '+',
            Self::Heard => '!',
            Self::Packet => '.',
            Self::Monitor => ' ',
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Connected => "conn",
            Self::Heard => "freq",
            Self::Packet => "pkt",
            Self::Monitor => "mon",
        }
    }

    /// Parse from LinBPQ's single-character code.
    pub(crate) fn from_char(ch: char) -> Option<Self> {
        match ch {
            '+' => Some(Self::Connected),
            '!' => Some(Self::Heard),
            '.' => Some(Self::Packet),
            ' ' => Some(Self::Monitor),
            _ => None,
        }
    }
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Connected => "connected",
            Self::Heard => "heard",
            Self::Packet => "packet",
            Self::Monitor => "monitor",
        })
    }
}

/// Input for recording a heard station.
///
/// Bundles the parameters for [`Handle::update`](crate::store::mheard::Handle::update) into
/// a single value, avoiding 8-argument function signatures.
#[derive(Debug, Clone)]
pub(crate) struct Heard {
    /// Source station identifier.
    pub id: station::Id,
    /// The port the station was heard on, by name, if there was one.
    pub port: Option<String>,
    /// How the station was heard.
    pub mode: Mode,
    /// When the station was heard.
    pub timestamp: Timestamp,
    /// Digipeater path (if any).
    pub digis: Vec<station::Id>,
    /// Frequency string (from rig controller).
    pub frequency: String,
    /// Maidenhead grid locator.
    pub locator: String,
}

/// A heard-station entry, suitable for display and persistence.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Source station identifier.
    pub id: station::Id,
    /// The port the station was heard on, by name, if there was one.
    pub port: Option<String>,
    /// Number of frames received from this station.
    pub count: u32,
    /// When this station was last heard.
    pub last_heard: Timestamp,
    /// How the station was heard.
    pub mode: Mode,
    /// Digipeater path (if any).
    pub digis: Vec<station::Id>,
    /// Frequency string (from rig controller, e.g. "14.076500").
    pub frequency: String,
    /// Maidenhead grid locator (up to 6 chars, e.g. "FN20").
    pub locator: String,
}

impl Entry {
    pub(crate) fn port(&self) -> &str {
        self.port.as_deref().unwrap_or("-")
    }
}
