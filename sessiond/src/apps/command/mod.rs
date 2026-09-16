// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Typed command argument and query data types.
//!
//! Defines the structured data types used for command arguments
//! (e.g. [`ListenArgs`], [`PortParam`]) and query results
//! (e.g. [`NodeEntry`], [`StatsData`]).
//!
//! Lexing (input boundary adapter) lives in `crate::apps::command::lex`;
//! formatting (output boundary adapter) lives in `crate::apps::format`.
//! This module owns the core data types that both sides share.

pub mod definitions;
pub mod error;
pub mod eval;
pub mod macros;
pub mod read;

use crate::types::netrom::{self, routing};
use crate::types::{fwd_history, port, station};
use jiff::Timestamp;

// ── Command argument types ───────────────────────────────────────────

/// Arguments for the LISTEN command.
#[derive(Debug, Clone, PartialEq)]
pub enum ListenArgs {
    /// Display usage.
    Show,
    /// Turn listening off.
    Off,
    /// Listen on specific ports.
    Ports(Vec<port::Num>),
}

/// Arguments for the PACLEN command.
#[derive(Debug, Clone, PartialEq)]
pub enum PaclenArgs {
    /// Display current value.
    Show,
    /// Set paclen to given value.
    Set(u16),
}

/// Arguments for the IDLETIME command.
#[derive(Debug, Clone, PartialEq)]
pub enum IdleTimeArgs {
    /// Display current value.
    Show,
    /// Set idle time to given value.
    Set(u16),
}

// ── Query data types ─────────────────────────────────────────────────

/// A session entry (for the `USERS` command).
#[derive(Debug, Clone, PartialEq)]
pub struct UserEntry {
    /// Left-hand side session description.
    pub local: String,
    /// Connection arrow (e.g. `<-->` or `<~~>`), if cross-linked.
    pub arrow: Option<String>,
    /// Right-hand side session description, if cross-linked.
    pub remote: Option<String>,
}

/// Node information (for the `INFO` command).
#[derive(Debug, Clone, PartialEq)]
pub struct InfoData {
    /// Node station identity.
    pub node_id: station::Id,
    /// Node alias.
    pub alias: String,
    /// Sysop-configured info message.
    pub info_msg: String,
    /// Number of active L4 sessions.
    pub session_count: usize,
}

/// A heard-station entry (for the `MHEARD` family).
#[derive(Debug, Clone, PartialEq)]
pub struct MheardEntry {
    /// Source station identity.
    pub id: station::Id,
    /// Port number the station was heard on.
    pub port: port::Num,
    /// When the station was last heard.
    pub last_heard: Timestamp,
    /// Number of frames received from this station.
    pub count: u32,
    /// How the station was heard.
    pub mode: crate::types::mheard::Mode,
    /// Digipeater path (if any).
    pub digis: Vec<station::Id>,
    /// Frequency string (from rig controller).
    pub frequency: String,
    /// Maidenhead grid locator.
    pub locator: String,
}

/// A linked (gateway) session entry (for the `LINKED` command).
#[derive(Debug, Clone, PartialEq)]
pub struct LinkedEntry {
    /// User station identity.
    pub user: station::Id,
    /// Local identity for this session.
    pub my_id: station::Id,
}

/// White Pages lookup result (for the `WP` command).
#[derive(Debug, Clone, PartialEq)]
pub enum WpResult {
    /// WP database summary (no callsign queried).
    Summary { record_count: usize },
    /// Record found.
    Found(WpRecord),
    /// Callsign not found.
    NotFound { query: String },
}

/// A White Pages record.
#[derive(Debug, Clone, PartialEq)]
pub struct WpRecord {
    /// Station identity.
    pub id: station::Id,
    /// WP record type.
    pub wp_type: String,
    /// Operator name.
    pub name: String,
    /// Home BBS.
    pub homebbs: String,
    /// QTH (location).
    pub qth: String,
    /// Postal/ZIP code.
    pub zip: String,
    /// Number of times seen.
    pub seen_count: u32,
}

/// APRS status data (for the `APRS` command).
#[derive(Debug, Clone, PartialEq)]
pub struct AprsData {
    /// Number of tracked stations.
    pub station_count: usize,
    /// Number of pending messages.
    pub messages_pending: usize,
    /// Most recently heard stations (up to 20).
    pub stations: Vec<AprsStation>,
}

/// An APRS station entry.
#[derive(Debug, Clone, PartialEq)]
pub struct AprsStation {
    /// Station identity.
    pub id: station::Id,
    /// Position (latitude, longitude), if known.
    pub pos: Option<(f64, f64)>,
    /// Number of packets received.
    pub packet_count: u32,
    /// Port the station was last heard on.
    pub last_port: port::Num,
}

/// System and per-port statistics (for the `STATS` command).
#[derive(Debug, Clone, PartialEq)]
pub struct StatsData {
    /// System-level statistics.
    pub system: Option<SystemStats>,
}

/// System-wide statistics.
#[derive(Debug, Clone, PartialEq)]
pub struct SystemStats {
    /// Station uptime.
    pub uptime: jiff::SignedDuration,
    /// Number of active sessions.
    pub sessions: usize,
    /// Number of active streams.
    pub streams: usize,
}

/// Node state diagnostic dump (for the `DUMP` command).
#[derive(Debug, Clone, PartialEq)]
pub struct DumpData {
    /// Node station identity.
    pub node_id: station::Id,
    /// Node alias.
    pub alias: String,
    /// Active session count.
    pub session_count: usize,
    /// Active stream count.
    pub stream_count: usize,
    /// Monitor log entry count.
    pub monitor_log: usize,
    /// MHeard entry count.
    pub mheard_count: usize,
    /// Active session summaries.
    pub sessions: Vec<DumpSessionEntry>,
}

/// A session summary in a diagnostic dump.
#[derive(Debug, Clone, PartialEq)]
pub struct DumpSessionEntry {
    /// User station identity.
    pub user: station::Id,
    /// Local identity.
    pub my_id: station::Id,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeName {
    pub alias: Option<netrom::Alias>,
    pub station: station::Id,
}

impl std::fmt::Display for NodeName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.alias {
            Some(alias) => write!(f, "{alias}:{}", self.station),
            None => write!(f, "{}", self.station),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodesData {
    pub nodes: Vec<NodeName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRoutes {
    pub node: NodeName,
    pub routes: Vec<routing::Destination>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighbourEntry {
    pub neighbour: routing::Neighbour,
    pub nodes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutesData {
    pub neighbours: Vec<NeighbourEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinksData {
    pub now: Timestamp,
    pub circuits: Vec<crate::core::transport::CircuitStatus>,
}

/// Node-global CTEXT.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeCtext {
    /// The CTEXT string (`None` if not set).
    pub ctext: Option<String>,
}

/// Users query result (for the `USERS` command).
#[derive(Debug, Clone, PartialEq)]
pub struct UsersData {
    /// Node identification string.
    pub node_id: String,
    /// Number of active sessions.
    pub session_count: usize,
    /// Active session entries.
    pub sessions: Vec<UserEntry>,
}

/// HADR forwarding statistics (for the `FWDSTAT` command).
#[derive(Debug, Clone)]
pub struct FwdStatData {
    /// Whether AutoFWD is enabled in the node configuration.
    pub enabled: bool,
    /// Per-destination forwarding histories.
    pub destinations: Vec<fwd_history::DestinationHistory>,
}

/// Wrapper for extended MHeard display, with display options.
#[derive(Debug, Clone)]
pub struct MheardExtDisplay {
    /// The MHeard entries to format.
    pub entries: Vec<MheardEntry>,
    /// Timezone for display.
    pub tz: jiff::tz::TimeZone,
    /// Whether to show verbose details (packet count, digipeater path).
    pub verbose: bool,
}

impl PartialEq for MheardExtDisplay {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
            && self.tz.iana_name() == other.tz.iana_name()
            && self.verbose == other.verbose
    }
}

/// Wrapper for AXIP heard entries, distinguishing them from the standard
/// MHeard list for formatting purposes.
#[derive(Debug, Clone, PartialEq)]
pub struct AxMheardList(pub Vec<MheardEntry>);

#[cfg(test)]
mod tests {

    // ── PortParam ────────────────────────────────────────────

    // ── PortParamSet ─────────────────────────────────────────

    // ── LinkDirection / LinkType Display ──────────────────────
}
