// SPDX-License-Identifier: MIT
// Portions ported from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Configuration data types for the noded node.
//!
//! The sub-configs a station's configuration is composed of, each
//! with a generated builder (via `derive_builder`) whose annotations
//! are the single source of truth for default values.  The root type
//! that holds them is [`station::Config`](crate::types::station::Config).
//!
//! The [`services`] submodule contains address and service types for the
//! unified service hierarchy.
//! Design: [services-config](/docs/design/services-config.md)

pub mod services;
pub mod sessions;
pub mod tnc;

use bitflags::bitflags;
use derive_builder::Builder;
use serde::{Deserialize, Serialize};

use crate::types::{port, station};

/// Per-sender/recipient/BBS lifetime override for bulletin housekeeping.
///
/// Used for `LTFROM`, `LTTO`, and `LTAT` config entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifetimeOverride {
    /// Callsign pattern to match.
    pub call: String,
    /// Lifetime in days.
    pub days: u32,
}

/// APRS digipeater path alias entry (e.g., WIDE with max hops 7).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AprsPathAlias {
    /// Callsign alias (e.g., "WIDE").
    pub call: String,
    /// Maximum hop count.
    pub hops: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub lat: f64,
    pub lon: f64,
}

/// APRS-IS authentication passcode (a 15-bit hash, 0-32767).
///
/// `None` in `Option<Passcode>` represents receive-only mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Passcode(u16);

impl Passcode {
    /// Create a passcode from a raw u16 value.
    pub fn new(value: u16) -> Self {
        Self(value & 0x7FFF)
    }
}

impl From<Passcode> for u16 {
    fn from(p: Passcode) -> u16 {
        p.0
    }
}

impl std::fmt::Display for Passcode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Security {
    None,
    StartTls,
    Tls,
}

impl Security {
    pub fn for_port(port: u16) -> Self {
        match port {
            465 | 995 => Self::Tls,
            _ => Self::StartTls,
        }
    }
}

impl std::str::FromStr for Security {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(Self::None),
            "starttls" => Ok(Self::StartTls),
            "tls" => Ok(Self::Tls),
            _ => Err(format!("{s:?} is not one of none, starttls, tls")),
        }
    }
}

/// ISP email gateway configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IspConfig {
    /// Whether the ISP gateway is enabled.
    pub enabled: bool,
    /// SMTP server hostname for outbound mail.
    pub smtp_host: String,
    /// SMTP server port (typically 25, 465, or 587).
    pub smtp_port: u16,
    pub smtp_security: Security,
    /// POP3 server hostname for inbound mail.
    pub pop3_host: String,
    /// POP3 server port (typically 110 or 995).
    pub pop3_port: u16,
    pub pop3_security: Security,
    /// Account username for SMTP/POP3 authentication.
    pub account_name: String,
    /// Account password for SMTP/POP3 authentication.
    pub account_pass: String,
    /// Whether SMTP AUTH LOGIN is required.
    pub auth_needed: bool,
    /// Enable Gmail-specific workarounds.
    pub gmail_mode: bool,
    /// Hostname to use in EHLO command.
    pub ehlo_name: String,
    /// Local domain for email addresses.
    pub my_domain: String,
    /// Interval in seconds between POP3 poll cycles.
    pub poll_interval_secs: u64,
    /// Route 44.x.x.x (AMPRNet) addresses directly.
    pub ampr_direct: bool,
    /// Remote email address for gateway.
    pub remote_email: String,
}

impl Default for IspConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            smtp_host: String::new(),
            smtp_port: 25,
            smtp_security: Security::for_port(25),
            pop3_host: String::new(),
            pop3_port: 110,
            pop3_security: Security::for_port(110),
            account_name: String::new(),
            account_pass: String::new(),
            auth_needed: false,
            gmail_mode: false,
            ehlo_name: String::new(),
            my_domain: String::new(),
            poll_interval_secs: 300,
            ampr_direct: false,
            remote_email: String::new(),
        }
    }
}

/// TNC emulator port configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TncEmuPortConfig {
    /// Whether this TNC emulator is enabled.
    pub enabled: bool,
    /// Emulation mode: "TNC2" or "DED" (WA8DED).
    pub mode: String,
    /// PTY device path (e.g. "/dev/ptmx" or a specific PTY).
    pub pty_path: String,
    /// Number of streams/channels.
    pub streams: u8,
    /// Station ID for TNC identification.
    pub callsign: Option<station::Id>,
}

impl Default for TncEmuPortConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: "TNC2".into(),
            pty_path: String::new(),
            streams: 1,
            callsign: None,
        }
    }
}

/// Configuration for a chat inter-node link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatLinkConfig {
    /// Remote station callsign.
    pub remote: station::Id,
    /// Local alias for this link.
    pub alias: String,
}

/// Configuration for the relay port (Winlink/PAT gateway service).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayConfig {
    pub tcp: services::Bindings,
    /// Send a warning message when the CMS is unavailable.
    pub fallback_to_relay: bool,
    pub authenticate: bool,
}

/// FBB-style filter rule from config.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FbbFilterConfig {
    pub action: char,
    pub msg_type: char,
    pub from: String,
    pub at: String,
    pub to: String,
    pub bid: String,
    pub max_len: usize,
}

impl Default for FbbFilterConfig {
    fn default() -> Self {
        Self {
            action: ' ',
            msg_type: ' ',
            from: String::new(),
            at: String::new(),
            to: String::new(),
            bid: String::new(),
            max_len: 0,
        }
    }
}

/// How a forwarding session reaches its partner.
///
/// A BBS on the same channel is an AX.25 link; one the network knows a
/// route to is a NET/ROM circuit.  Which it is belongs beside the
/// partner's callsign, not in the code that dials (usrv-bdz).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ForwardVia {
    /// A NET/ROM circuit, routed by the engine.  What a partner with no
    /// address of its own is assumed to be.
    #[default]
    Netrom,
    /// A connected-mode AX.25 link on a port, through digipeaters where
    /// there are any.
    Ax25 {
        /// The port to call on.
        port: crate::types::port::Num,
        /// Digipeaters to route through, in order.
        via: Vec<station::Id>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbtpPartner {
    pub password: crate::types::abtp::Password,
    pub call: Option<station::Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeBand {
    pub start: jiff::civil::Time,
    pub end: jiff::civil::Time,
}

impl TimeBand {
    pub fn contains(&self, at: jiff::civil::Time) -> bool {
        let minute = jiff::civil::time(at.hour(), at.minute(), 0, 0);
        if self.start <= self.end {
            self.start <= minute && minute <= self.end
        } else {
            self.start <= minute || minute <= self.end
        }
    }

    pub fn parse(band: &str) -> Option<TimeBand> {
        let hhmm = |s: &str| {
            if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            jiff::civil::Time::new(s[..2].parse().ok()?, s[2..].parse().ok()?, 0, 0).ok()
        };
        let (start, end) = band.split_once('-')?;
        Some(TimeBand { start: hhmm(start)?, end: hhmm(end)? })
    }
}

/// Configuration for a mail forwarding remote.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ForwardRemoteConfig {
    /// Remote station identifier (required for routing).
    pub id: Option<station::Id>,
    /// How to reach the partner when it is time to forward.
    pub via: ForwardVia,
    pub abtp: Option<AbtpPartner>,
    /// Whether forwarding to this remote is enabled.
    pub enabled: bool,
    /// Callsigns to forward TO (personal messages).
    pub to_calls: Vec<String>,
    /// Hierarchical address prefixes to forward AT.
    pub at_calls: Vec<String>,
    /// Hierarchical address patterns for bulletins.
    pub ha_patterns: Vec<String>,
    /// Hierarchical address patterns for personal messages.
    pub ha_patterns_personal: Vec<String>,
    /// Forwarding interval in seconds.
    pub fwd_interval: u32,
    /// Reverse forwarding interval in seconds (0 = same as fwd_interval).
    pub rev_fwd_interval: u32,
    /// Whether this partner initiates reverse forwarding.
    pub reverse_flag: bool,
    /// Maximum FBB block size.
    pub max_fbb_block_size: usize,
    /// Whether B1 (LZH) compression is allowed.
    pub allow_b1: bool,
    /// Whether B2 (binary compressed) protocol is allowed.
    pub allow_b2: bool,
    /// Only forward personal messages to this partner.
    pub personal_only: bool,
    /// Forward new messages immediately (don't wait for interval timer).
    pub send_new: bool,
    /// Connect timeout in seconds.
    pub con_timeout: u32,
    /// Hierarchical address of this BBS partner (for routing decisions).
    pub bbsha: String,
    /// Forwarding time bands as strings, e.g. "0000-0600", "1800-2359".
    /// Forwarding only occurs during these time windows (empty = always forward).
    pub fwd_times: Vec<TimeBand>,
    /// Connect script lines.
    pub connect_script: Vec<String>,
}

impl Default for ForwardRemoteConfig {
    fn default() -> Self {
        Self {
            id: None,
            via: ForwardVia::default(),
            abtp: None,
            enabled: true,
            to_calls: Vec::new(),
            at_calls: Vec::new(),
            ha_patterns: Vec::new(),
            ha_patterns_personal: Vec::new(),
            fwd_interval: 3600,
            rev_fwd_interval: 0,
            reverse_flag: false,
            max_fbb_block_size: 10000,
            allow_b1: false,
            allow_b2: false,
            personal_only: false,
            send_new: false,
            con_timeout: 120,
            bbsha: String::new(),
            fwd_times: Vec::new(),
            connect_script: Vec::new(),
        }
    }
}

/// MQTT configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MqttConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

bitflags! {
    /// KISS option flags.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub struct KissFlags: u16 {
        const CHECKSUM     = 0x0001;
        const POLLINGKISS  = 0x0002;
        const ACKMODE      = 0x0004;
        const POLLEDKISS   = 0x0008;
        const D700         = 0x0010;
        const TNCX         = 0x0020;
        const PITNC        = 0x0040;
        const NOPARAMS     = 0x0080;
        const FLDIGI       = 0x0100;
        const TRACKER      = 0x0200;
        const FASTI2C      = 0x0400;
    }
}

// ---------------------------------------------------------------------------
// Builder error type
// ---------------------------------------------------------------------------

/// Error returned by config builder `.build()` methods.
#[derive(Debug, thiserror::Error)]
pub enum ConfigBuildError {
    /// A required field was not initialized.
    #[error("uninitialized field: {0}")]
    UninitializedField(String),
    /// A field value failed validation.
    #[error("validation error: {0}")]
    Validation(String),
}

impl From<derive_builder::UninitializedFieldError> for ConfigBuildError {
    fn from(e: derive_builder::UninitializedFieldError) -> Self {
        Self::UninitializedField(e.to_string())
    }
}

impl From<String> for ConfigBuildError {
    fn from(s: String) -> Self {
        Self::Validation(s)
    }
}

// ---------------------------------------------------------------------------
// Identity
// ---------------------------------------------------------------------------

/// Station identity: callsigns, aliases, and unique identifiers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct StationConfig {
    /// The station's callsign.
    #[builder(default)]
    pub callsign: Option<station::Id>,
    /// The callsign NET/ROM circuits are addressed to, when it is
    /// not the station's.
    #[builder(default)]
    pub netrom_callsign: Option<station::Id>,
    /// The callsign the node places AX.25 calls as, when it is not
    /// the station's.
    #[builder(default)]
    pub ax25_callsign: Option<station::Id>,
    /// The connect text sent to a caller.
    #[builder(default)]
    pub ctext: String,
    /// What the INFO command shows.
    #[builder(default)]
    pub info: String,
    /// The Maidenhead locator.
    #[builder(default)]
    pub locator: String,
    #[builder(default)]
    pub position: Option<Position>,
    /// Offer SRP authentication to BBS callers.
    #[builder(default)]
    pub srp_enable_bbs: bool,
    /// The certificate for listeners that do not name their own.
    #[builder(default)]
    pub tls: TlsConfig,
}

impl Default for StationConfig {
    fn default() -> Self {
        StationConfigBuilder::default().build().expect("default StationConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// The protocol engine
// ---------------------------------------------------------------------------

/// Where the protocol engine serves the session interface.
///
/// Naming it attaches the station to the engine, so calls reach the
/// air and callers reach the station's services.  Naming none leaves
/// the station unattached: the local services still work, and radio
/// calls are refused honestly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TncConfig {
    /// The gRPC endpoint the engine listens on, `http://host:port`.
    pub address: tnc::Address,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionsConfig {
    pub address: sessions::Address,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonConfig {
    pub address: tnc::Address,
}

// ---------------------------------------------------------------------------
// AX.25 / L2
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// NET/ROM / L3
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Transport / L4
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Chat
// ---------------------------------------------------------------------------

/// Chat service configuration.
///
/// Presence in [`ServicesConfig`](services::ServicesConfig) means the chat
/// service is offered.  `None` = chat disabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct ChatConfig {
    /// Where chat answers callers: its own AX.25 callsign, its
    /// NET/ROM alias, or both.  Empty means chat is reachable only
    /// by command from the node.
    #[serde(default)]
    #[builder(default)]
    pub address: Vec<services::Address>,
    /// Welcome message shown when a user joins chat.
    #[builder(default)]
    pub welcome: String,
    /// Inter-node chat links.
    #[builder(default)]
    pub links: Vec<ChatLinkConfig>,
}

impl Default for ChatConfig {
    fn default() -> Self {
        ChatConfigBuilder::default().build().expect("default ChatConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// OpenTelemetry and logging configuration.
///
/// Environment variables override config file values per the OTel specification:
/// - `OTEL_EXPORTER_OTLP_ENDPOINT` overrides [`otlp_endpoint`](Self::otlp_endpoint)
/// - `OTEL_SERVICE_NAME` overrides [`service_name`](Self::service_name)
/// - `RUST_LOG` overrides [`log_filter`](Self::log_filter)
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct TelemetryConfig {
    /// OTLP exporter endpoint (e.g. `"http://localhost:4317"`).
    ///
    /// When set, traces and logs are exported via OTLP/gRPC.
    /// Override: `OTEL_EXPORTER_OTLP_ENDPOINT`.
    #[builder(default)]
    pub otlp_endpoint: Option<String>,
    /// OpenTelemetry service name.
    ///
    /// Override: `OTEL_SERVICE_NAME`.
    #[builder(default = "\"noded\".into()")]
    pub service_name: String,
    /// Tracing filter directive (e.g. `"info"`, `"usrv=debug,tower=warn"`).
    ///
    /// Override: `RUST_LOG`.
    #[builder(default = "\"info\".into()")]
    pub log_filter: String,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        TelemetryConfigBuilder::default().build().expect("default TelemetryConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// Security / Authentication
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// TLS
// ---------------------------------------------------------------------------

/// TLS certificate configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct TlsConfig {
    /// Path to PEM-encoded certificate chain.
    #[builder(default)]
    pub cert_path: Option<String>,
    /// Path to PEM-encoded private key.
    #[builder(default)]
    pub key_path: Option<String>,
    /// Generate a self-signed certificate when no cert/key paths are set.
    #[builder(default)]
    pub auto_cert: bool,
}

impl Default for TlsConfig {
    fn default() -> Self {
        TlsConfigBuilder::default().build().expect("default TlsConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

/// Storage path configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct StorageConfig {
    /// Path to the main config file (set at startup, not from config file).
    #[builder(default)]
    pub config_file_path: String,
    /// Base data directory for logs and runtime data.
    #[builder(default = "String::from(\".\")")]
    pub data_dir: String,
    /// Directory for SQLite database files.
    #[builder(default = "String::from(\"./data\")")]
    pub sqlite_data_dir: String,
}

impl Default for StorageConfig {
    fn default() -> Self {
        StorageConfigBuilder::default().build().expect("default StorageConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// APRS
// ---------------------------------------------------------------------------

/// APRS (Automatic Packet Reporting System) configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AprsStationConfig {
    pub id: station::Id,
    /// Destination address for APRS packets (e.g. "APBPQR").
    pub dest: String,
    pub ports: Vec<port::Num>,
    /// Receive-only mode (do not transmit beacons).
    pub rx_only: bool,
    /// Maximum tracked stations in the APRS database.
    pub max_stations: usize,
    /// Filesystem path to an APRS symbol icon sheet (PNG).
    pub icon_file: Option<String>,
    pub beacon: Option<AprsBeacon>,
    pub igate: Option<AprsIgate>,
    pub digipeat: AprsDigipeat,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AprsBeacon {
    pub interval: u32,
    pub path: Vec<String>,
    pub symbol: AprsSymbol,
    pub position: Position,
    pub phg: String,
    pub status: String,
}

impl AprsBeacon {
    pub fn new(position: Position) -> Self {
        Self {
            interval: 1800,
            path: vec!["WIDE1-1".to_string(), "WIDE2-1".to_string()],
            symbol: AprsSymbol { table: b'/', code: b'#' },
            position,
            phg: String::new(),
            status: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AprsSymbol {
    pub table: u8,
    pub code: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AprsIgate {
    pub host: String,
    pub port: u16,
    pub passcode: Option<Passcode>,
    pub filter: String,
    pub path: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AprsDigipeat {
    pub trace: Vec<AprsPathAlias>,
    pub flood: Vec<AprsPathAlias>,
}

// ---------------------------------------------------------------------------
// Mail / BBS
// ---------------------------------------------------------------------------

/// BBS and mail subsystem configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct MailConfig {
    /// Base directory for mail data files.
    #[builder(default = "String::from(\"./mail\")")]
    pub data_dir: String,
    /// OTP keyphrase for BBS AUTH command (`None` = OTP disabled).
    #[builder(default)]
    pub otp_keyphrase: Option<String>,
    /// Enable White Pages directory.
    #[builder(default)]
    pub wp_enabled: bool,
    /// Lifetime for personal messages (days).
    #[builder(default = "30")]
    pub personal_lifetime_days: u32,
    /// Lifetime for bulletin messages (days).
    #[builder(default = "30")]
    pub bulletin_lifetime_days: u32,
    /// Lifetime for traffic messages (days).
    #[builder(default = "30")]
    pub traffic_lifetime_days: u32,
    /// Lifetime for BID entries (days).
    #[builder(default = "60")]
    pub bid_lifetime_days: u32,
    /// Housekeeping interval.  `None` disables periodic housekeeping.
    #[builder(default = "Some(std::time::Duration::from_secs(24 * 3600))")]
    pub maint_interval: Option<std::time::Duration>,
    /// Per-sender lifetime overrides.
    #[builder(default)]
    pub ltfrom: Vec<LifetimeOverride>,
    /// Per-recipient lifetime overrides.
    #[builder(default)]
    pub ltto: Vec<LifetimeOverride>,
    /// Per-BBS (via/@) lifetime overrides.
    #[builder(default)]
    pub ltat: Vec<LifetimeOverride>,
    /// This station's own hierarchical address, which says what area a
    /// bulletin has reached.
    #[builder(default)]
    pub bbsha: String,
    /// Use 4-character continent codes in hierarchical address routing.
    #[builder(default)]
    pub four_char_cont: bool,
    /// Readdress locally-originated messages.
    #[builder(default)]
    pub readdress_local: bool,
    /// Readdress messages received from other BBSes.
    #[builder(default)]
    pub readdress_received: bool,
    /// Warn sysop when no forward route exists for a received P or T message.
    #[builder(default = "true")]
    pub warn_no_route: bool,
    /// Allow personal messages to be forwarded to multiple BBSes.
    #[builder(default)]
    pub send_p_to_multiple: bool,
    /// Maximum outgoing message size in bytes.
    #[builder(default = "99999")]
    pub max_tx_size: u32,
    /// Maximum incoming message size in bytes.
    #[builder(default = "99999")]
    pub max_rx_size: u32,
    /// Don't hold messages from new/unknown users.
    #[builder(default)]
    pub dont_hold_new_users: bool,
    /// Send SYS-type messages to SYSOP callsign.
    #[builder(default)]
    pub send_sys_to_sysop_call: bool,
    /// Send BBS-addressed messages to SYSOP callsign.
    #[builder(default)]
    pub send_bbs_to_sysop_call: bool,
    /// Generate non-delivery reports for expired personal messages.
    #[builder(default = "true")]
    pub send_non_delivery_msgs: bool,
    /// Use local time for forwarding timebands and connect scripts.
    #[builder(default)]
    pub localtime: bool,
    /// Maximum age (days) for incoming bulletin messages.
    #[builder(default = "30")]
    pub max_age_days: u32,
    /// Lifetime (days) for inactive user records (0 = never expire).
    #[builder(default)]
    pub user_lifetime_days: u32,
    /// Forwarding alias definitions (pipe-separated).
    #[builder(default)]
    pub fwd_aliases: Vec<String>,
    /// Kill messages stuck in 'unsent' status during housekeeping.
    #[builder(default)]
    pub override_unsent: bool,
    /// Suppress automatic maintenance notification email.
    #[builder(default)]
    pub suppress_maint_email: bool,
    /// Generate traffic reports during housekeeping.
    #[builder(default = "true")]
    pub generate_traffic_report: bool,
    /// Forward partner configurations.
    #[builder(default)]
    pub forward_remotes: Vec<ForwardRemoteConfig>,
    /// Message rejection filters.
    #[builder(default)]
    pub filters: MailFilterConfig,
    /// AutoFWD (dynamic forwarding path selection).
    #[builder(default)]
    pub autofwd: AutofwdConfig,
    /// Where the BBS answers callers.
    #[builder(default)]
    pub address: Vec<services::Address>,
    /// The SMTP listener.
    #[builder(default)]
    pub smtp: Option<SmtpConfig>,
    /// The POP3 listener.
    #[builder(default)]
    pub pop3: Option<Pop3Config>,
    /// The NNTP listener.
    #[builder(default)]
    pub nntp: Option<NntpConfig>,
    /// The IMAP listener.
    #[builder(default)]
    pub imap: Option<ImapConfig>,
    /// The FTP listener.
    #[builder(default)]
    pub ftp: Option<FtpConfig>,
    /// Where ABTP forwarding partners are answered.
    #[builder(default)]
    pub abtp: Option<services::AbtpService>,
}

impl Default for MailConfig {
    fn default() -> Self {
        MailConfigBuilder::default().build().expect("default MailConfig is valid")
    }
}

/// Message rejection and hold filters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct MailFilterConfig {
    /// Reject messages from these senders.
    #[builder(default)]
    pub rej_from: Vec<String>,
    /// Reject messages to these recipients.
    #[builder(default)]
    pub rej_to: Vec<String>,
    /// Reject messages at (via) these BBSes.
    #[builder(default)]
    pub rej_at: Vec<String>,
    /// Reject messages with these BIDs.
    #[builder(default)]
    pub rej_bid: Vec<String>,
    /// Hold messages from these senders.
    #[builder(default)]
    pub hold_from: Vec<String>,
    /// Hold messages to these recipients.
    #[builder(default)]
    pub hold_to: Vec<String>,
    /// Hold messages at (via) these BBSes.
    #[builder(default)]
    pub hold_at: Vec<String>,
    /// Hold messages with these BIDs.
    #[builder(default)]
    pub hold_bid: Vec<String>,
    /// Bad word list for content filtering.
    #[builder(default)]
    pub bad_words: Vec<String>,
    /// Filter WP bulletins.
    #[builder(default)]
    pub filter_wp_bulls: bool,
    /// Don't validate the FROM callsign.
    #[builder(default)]
    pub dont_check_from_call: bool,
    /// Refuse all bulletin messages.
    #[builder(default)]
    pub refuse_bulls: bool,
    /// FBB-style filter rules.
    #[builder(default)]
    pub fbb_filters: Vec<FbbFilterConfig>,
}

impl Default for MailFilterConfig {
    fn default() -> Self {
        MailFilterConfigBuilder::default().build().expect("default MailFilterConfig is valid")
    }
}

/// Automatic forwarding configuration (HADR algorithm).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct AutofwdConfig {
    /// Enable automatic forward partner selection.
    #[builder(default)]
    pub enabled: bool,
    /// Reselection interval (seconds).
    #[builder(default = "3600")]
    pub reselect_interval_secs: u32,
    /// Enable JSON persistence of HADR data across restarts.
    #[builder(default)]
    pub persist: bool,
    /// Path to the HADR persistence file.
    #[builder(default)]
    pub file: String,
}

impl Default for AutofwdConfig {
    fn default() -> Self {
        AutofwdConfigBuilder::default().build().expect("default AutofwdConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// Per-service configs (presence = enabled)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transmit {
    Anyone,
    #[default]
    Local,
    Proved,
}

impl Transmit {
    pub fn allows(self, listener: &std::net::SocketAddr) -> bool {
        match self {
            Self::Anyone => true,
            Self::Local => listener.ip().is_loopback(),
            Self::Proved => false,
        }
    }
}

impl std::str::FromStr for Transmit {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "anyone" => Ok(Self::Anyone),
            "local" => Ok(Self::Local),
            "proved" => Ok(Self::Proved),
            _ => Err(format!("{s:?} is not one of anyone, local, proved")),
        }
    }
}

/// Telnet server configuration.
///
/// Present on [`station::Config`] as `Option<TelnetConfig>` — `None` means
/// the telnet service is not configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelnetConfig {
    /// TCP bindings (host:port, optionally with TLS).
    pub tcp: services::Bindings,
    #[serde(default)]
    pub transmit: Transmit,
}

/// SSH server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
    /// Host key file path.  `None` defers to the server's default
    /// (a key persisted under the storage directory).
    pub host_key: Option<String>,
    #[serde(default)]
    pub transmit: Transmit,
}

/// HTTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
    /// Enable WebSocket Remote Host Protocol.
    #[serde(default = "default_true")]
    pub rhp_enabled: bool,
}

/// SMTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmtpConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// POP3 server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pop3Config {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// NNTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NntpConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// IMAP4 server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImapConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// Finger protocol server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// FTP server configuration (read-only access to message store).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtpConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
    /// Passive port range for data connections.
    #[serde(default = "FtpConfig::default_passive_ports")]
    pub passive_ports: (u16, u16),
}

impl FtpConfig {
    /// Default passive port range for FTP data connections.
    pub fn default_passive_ports() -> (u16, u16) {
        (49152, 65535)
    }
}

fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// AGW
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// UPnP
// ---------------------------------------------------------------------------

/// UPnP port-forwarding configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpnpConfig {}

// ---------------------------------------------------------------------------
// Top-level station config
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_defaults_serve_telnet_ssh_http() {
        let svc = services::ServicesConfig::station_defaults();
        assert_eq!(svc.telnet.as_ref().unwrap().tcp[0].addr.port(), 8010);
        assert_eq!(svc.ssh.as_ref().unwrap().tcp[0].addr.port(), 8022);
        assert_eq!(svc.http.as_ref().unwrap().tcp[0].addr.port(), 8080);
        assert!(svc.chat.is_none());
        assert!(svc.mail.is_none());
    }

    #[test]
    fn mail_config_builder_defaults() {
        let mail = MailConfigBuilder::default().build().unwrap();
        assert_eq!(mail.personal_lifetime_days, 30);
        assert_eq!(mail.bid_lifetime_days, 60);
        assert!(mail.warn_no_route);
        assert!(mail.send_non_delivery_msgs);
        assert!(mail.generate_traffic_report);
    }

    // ── Passcode ────────────────────────────────────────────────

    #[test]
    fn passcode_new_masks_to_15_bits() {
        let p = Passcode::new(0xFFFF);
        assert_eq!(u16::from(p), 0x7FFF);
    }

    #[test]
    fn passcode_new_preserves_valid_value() {
        let p = Passcode::new(12345);
        assert_eq!(u16::from(p), 12345);
    }

    #[test]
    fn passcode_new_zero() {
        let p = Passcode::new(0);
        assert_eq!(u16::from(p), 0);
    }

    #[test]
    fn passcode_new_max_valid() {
        let p = Passcode::new(0x7FFF);
        assert_eq!(u16::from(p), 0x7FFF);
    }

    #[test]
    fn passcode_display() {
        let p = Passcode::new(12345);
        assert_eq!(p.to_string(), "12345");
    }

    #[test]
    fn passcode_display_zero() {
        let p = Passcode::new(0);
        assert_eq!(p.to_string(), "0");
    }

    #[test]
    fn passcode_serde_roundtrip() {
        let p = Passcode::new(9876);
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(json, "9876");
        let back: Passcode = serde_json::from_str(&json).unwrap();
        assert_eq!(back, p);
    }

    // ── FtpConfig::default_passive_ports ─────────────────────────

    #[test]
    fn ftp_default_passive_ports() {
        let (lo, hi) = FtpConfig::default_passive_ports();
        assert_eq!(lo, 49152);
        assert_eq!(hi, 65535);
    }
}
