// SPDX-License-Identifier: ISC

//! Typed command argument and query data types.
//!
//! Defines the structured data types used for query results
//! (e.g. [`MheardEntry`], [`StatsData`]).
//!
//! Reading (input boundary adapter) lives in [`read`];
//! formatting (output boundary adapter) lives in `crate::command::format`.
//! This module owns the core data types that both sides share.

pub(crate) mod definitions;
pub(crate) mod definitions_parser;
pub(crate) mod error;
pub(crate) mod eval;
pub mod format;
pub(crate) mod line;
pub(crate) mod macros;
pub(crate) mod read;
pub(crate) mod stack;

use urf::types::netrom;

use crate::types::fwd_history;
use jiff::Timestamp;
use urf::types::message;
use urf::types::netrom::routing;
use urf::types::port;
use urf::types::station;

// ── Query data types ─────────────────────────────────────────────────

/// A session entry (for the `USERS` command).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UserEntry {
    /// Left-hand side session description.
    pub local: String,
    pub placed: Option<String>,
    pub doing: Option<String>,
    pub on_for: std::time::Duration,
}

/// Node information (for the `INFO` command).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InfoData {
    /// Node station identity.
    pub node_id: station::Id,
    /// Node alias.
    pub alias: Option<urf::types::netrom::Alias>,
    /// Sysop-configured info message.
    pub info_msg: String,
    /// Number of active L4 sessions.
    pub session_count: usize,
}

/// A heard-station entry (for the `MHEARD` family).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MheardEntry {
    /// Source station identity.
    pub id: station::Id,
    /// Port name the station was heard on.
    pub port: Option<port::Name>,
    /// When the station was last heard.
    pub last_heard: Timestamp,
    /// Number of frames received from this station.
    pub count: u32,
    /// How the station was heard.
    pub mode: crate::types::mheard::Mode,
    /// Digipeater path (if any).
    pub digis: Vec<station::Id>,
    /// Frequency string (from rig controller), when one was reported.
    pub frequency: Option<String>,
    /// Maidenhead grid locator, when one was reported.
    pub locator: Option<String>,
}

/// The MHEARD list with the moment it is shown at, so the ages are
/// the display's to compute.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MheardDisplay {
    pub entries: Vec<MheardEntry>,
    pub now: Timestamp,
}

impl MheardEntry {
    pub(crate) fn port(&self) -> &str {
        self.port.as_deref().unwrap_or("-")
    }

    pub(crate) fn heard_at(&self, tz: &jiff::tz::TimeZone) -> String {
        self.last_heard.to_zoned(tz.clone()).strftime("%Y-%m-%d %H:%M:%S").to_string()
    }
}

/// A linked (gateway) session entry (for the `LINKED` command).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LinkedEntry {
    /// User station identity.
    pub user: station::Id,
    /// Local identity for this session.
    pub my_id: station::Id,
}

/// White Pages lookup result (for the `WP` command).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WpResult {
    /// WP database summary (no callsign queried).
    Summary { record_count: usize },
    /// Record found.
    Found(WpRecord),
    /// Callsign not found.
    NotFound { call: station::Callsign },
}

/// A White Pages record.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WpRecord {
    /// Station identity.
    pub id: station::Id,
    /// WP record type.
    pub wp_type: crate::types::wp::Type,
    /// Operator name.
    pub name: String,
    /// Home BBS.
    pub homebbs: Option<message::At>,
    /// QTH (location).
    pub qth: String,
    /// Postal/ZIP code.
    pub zip: String,
    /// Number of times seen.
    pub seen_count: u32,
}

/// APRS status data (for the `APRS` command).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AprsData {
    /// Number of tracked stations.
    pub station_count: usize,
    /// Number of pending messages.
    pub messages_pending: usize,
    /// Most recently heard stations (up to 20).
    pub stations: Vec<AprsStation>,
}

/// An APRS station entry.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AprsStation {
    /// Station identity.
    pub id: station::Id,
    /// Position (latitude, longitude), if known.
    pub pos: Option<(f64, f64)>,
    pub range: Option<crate::aprs::geo::Range>,
    /// Number of packets received.
    pub packet_count: u32,
    /// Port the station was last heard on.
    pub last_port: port::Name,
}

/// System and per-port statistics (for the `STATS` command).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StatsData {
    /// System-level statistics.
    pub system: SystemStats,
    pub engine: EngineState,
}

/// System-wide statistics.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SystemStats {
    /// Station uptime.
    pub uptime: jiff::SignedDuration,
    /// Number of active sessions.
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EngineState {
    Attached { listeners: usize, circuits: usize },
    NotAttached,
    OutOfReach(String),
}

impl From<Result<&urf::transport::Status, &urf::transport::EngineError>> for EngineState {
    fn from(status: Result<&urf::transport::Status, &urf::transport::EngineError>) -> Self {
        use urf::transport::EngineError;
        match status {
            Ok(status) => Self::Attached {
                listeners: status.listeners.len(),
                circuits: status.circuits.len(),
            },
            Err(EngineError::NoBackend) => Self::NotAttached,
            Err(EngineError::Failed(reason)) => Self::OutOfReach(reason.clone()),
        }
    }
}

impl std::fmt::Display for EngineState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Attached { listeners, circuits } => {
                write!(f, "attached: {listeners} listener(s), {circuits} circuit(s)")
            }
            Self::NotAttached => f.write_str("not attached"),
            Self::OutOfReach(reason) => write!(f, "out of reach: {reason}"),
        }
    }
}

/// Node state diagnostic dump (for the `DUMP` command).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DumpData {
    /// Node station identity.
    pub node_id: station::Id,
    /// Node alias.
    pub alias: Option<urf::types::netrom::Alias>,
    /// Active session count.
    pub session_count: usize,
    /// Monitor log entry count.
    pub monitor_log: usize,
    /// MHeard entry count.
    pub mheard_count: usize,
    /// Active session summaries.
    pub sessions: Vec<DumpSessionEntry>,
    pub engine: EngineState,
}

/// A session summary in a diagnostic dump.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DumpSessionEntry {
    /// User station identity.
    pub user: station::Id,
    /// Local identity.
    pub my_id: station::Id,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeName {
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
pub(crate) struct NodesData {
    pub nodes: Vec<NodeName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeRoutes {
    pub node: NodeName,
    pub routes: Vec<routing::Destination>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NeighborEntry {
    pub neighbor: routing::Neighbor,
    pub nodes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoutesData {
    pub neighbors: Vec<NeighborEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinksData {
    pub now: Timestamp,
    pub circuits: Vec<urf::transport::CircuitStatus>,
}

/// Node-global CTEXT.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NodeCtext {
    /// The CTEXT string (`None` if not set).
    pub ctext: Option<String>,
}

/// Users query result (for the `USERS` command).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UsersData {
    /// Active session entries.
    pub sessions: Vec<UserEntry>,
}

/// HADR forwarding statistics (for the `FWDSTAT` command).
#[derive(Debug, Clone)]
pub(crate) struct FwdStatData {
    /// Whether AutoFWD is enabled in the node configuration.
    pub enabled: bool,
    /// Per-destination forwarding histories.
    pub destinations: Vec<fwd_history::DestinationHistory>,
}

/// Wrapper for extended MHeard display, with display options.
#[derive(Debug, Clone)]
pub(crate) struct MheardExtDisplay {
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
