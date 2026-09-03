// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Configuration data types for the ubpq node.
//!
//! [`StationConfig`] is the canonical configuration type, decomposing station
//! settings into task-oriented sub-configs.  Each sub-config has a generated
//! builder (via `derive_builder`) whose annotations are the single source of
//! truth for default values.
//!
//! The [`services`] submodule contains address and service types for the
//! unified service hierarchy.
//! Design: [services-config](/docs/design/services-config.md)

pub mod services;

use std::time::Duration;

use bitflags::bitflags;
use derive_builder::Builder;
use serde::{Deserialize, Serialize};

use crate::types::station;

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
    pub max_hops: u8,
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
    /// POP3 server hostname for inbound mail.
    pub pop3_host: String,
    /// POP3 server port (typically 110 or 995).
    pub pop3_port: u16,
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
            pop3_host: String::new(),
            pop3_port: 110,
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

/// UPnP port mapping entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpnpMapping {
    /// Protocol ("TCP" or "UDP").
    pub protocol: String,
    /// Internal (LAN) port.
    pub lan_port: u16,
    /// External (WAN) port (defaults to lan_port if not specified).
    pub wan_port: u16,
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
    /// Application mask for connections.
    pub appl_mask: u32,
}

impl Default for TncEmuPortConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: "TNC2".into(),
            pty_path: String::new(),
            streams: 1,
            callsign: None,
            appl_mask: 0,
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
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RelayConfig {
    /// TCP listen port (default 8772).
    pub port: u16,
    /// Application name to connect relay sessions to (e.g. "BBS").
    pub appl: String,
    /// Send a warning message when the CMS is unavailable.
    pub fallback_to_relay: bool,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self { port: 8772, appl: String::new(), fallback_to_relay: false }
    }
}

/// FBB-style filter rule from config.
#[derive(Debug, Clone, Serialize, Deserialize)]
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

/// GPS source configuration for APRS beaconing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GpsSourceConfig {
    Gpsd { host: String, port: u16 },
    BlueNmea { host: String, port: u16 },
    Serial { device: String, baud: u32 },
}

/// Configuration for a mail forwarding remote.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ForwardRemoteConfig {
    /// Remote station identifier (required for routing).
    pub id: Option<station::Id>,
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
    /// Whether FBB blocked mode is allowed.
    pub allow_blocked: bool,
    /// Whether FBB compressed mode is allowed.
    pub allow_compressed: bool,
    /// Whether B1 (LZH) compression is allowed.
    pub allow_b1: bool,
    /// Whether B2 (binary compressed) protocol is allowed.
    pub allow_b2: bool,
    /// Send Ctrl-Z instead of /ex to terminate messages.
    pub send_ctrl_z: bool,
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
    pub fwd_times: Vec<String>,
    /// Connect script lines.
    pub connect_script: Vec<String>,
}

impl Default for ForwardRemoteConfig {
    fn default() -> Self {
        Self {
            id: None,
            enabled: true,
            to_calls: Vec::new(),
            at_calls: Vec::new(),
            ha_patterns: Vec::new(),
            ha_patterns_personal: Vec::new(),
            fwd_interval: 3600,
            rev_fwd_interval: 0,
            reverse_flag: false,
            max_fbb_block_size: 10000,
            allow_blocked: false,
            allow_compressed: false,
            allow_b1: false,
            allow_b2: false,
            send_ctrl_z: false,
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
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct IdentityConfig {
    /// Primary node callsign (required for a working station).
    #[builder(default)]
    pub node_id: Option<station::Id>,
    /// Node alias (up to 6 characters, for NET/ROM NODES broadcasts).
    #[builder(default)]
    pub node_alias: String,
    /// BBS callsign-SSID (if the BBS is active).
    #[builder(default)]
    pub bbs_id: Option<station::Id>,
    /// BBS NET/ROM alias (up to 6 characters).
    #[builder(default)]
    pub bbs_alias: String,
    /// BBS NET/ROM quality for NODES broadcasts.
    #[builder(default)]
    pub bbs_qual: u16,
    /// Additional AX.25 callsign-SSID for L2 connections to the BBS.
    ///
    /// LinBPQ checks L2ALIAS for all applications (including BBS and CHAT)
    /// when matching incoming L2 connections.  This is distinct from `bbs_id`
    /// (the primary callsign) and `bbs_alias` (the NET/ROM alias).
    #[builder(default)]
    pub bbs_l2_alias: Option<station::Id>,
    /// Chat callsign-SSID (if the chat service is active).
    #[builder(default)]
    pub chat_id: Option<station::Id>,
    /// Chat NET/ROM alias (up to 6 characters).
    #[builder(default)]
    pub chat_alias: String,
    /// Chat NET/ROM quality for NODES broadcasts.
    #[builder(default)]
    pub chat_qual: u16,
    /// Additional AX.25 callsign-SSID for L2 connections to chat.
    ///
    /// Same as `bbs_l2_alias` but for the chat service.
    #[builder(default)]
    pub chat_l2_alias: Option<station::Id>,
    /// NET/ROM routing callsign (defaults to `node_id` if not set).
    #[builder(default)]
    pub netrom_id: Option<station::Id>,
}

impl Default for IdentityConfig {
    fn default() -> Self {
        IdentityConfigBuilder::default().build().expect("default IdentityConfig is valid")
    }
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
// Beacons
// ---------------------------------------------------------------------------

/// Beacon and identification message configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct BeaconConfig {
    /// Interval between ID beacon transmissions (`None` = disabled).
    #[builder(default = "Some(Duration::from_secs(10))")]
    pub id_interval: Option<Duration>,
    /// Interval between BTEXT beacon transmissions (`None` = disabled).
    #[builder(default)]
    pub bt_interval: Option<Duration>,
    /// Station identification message (transmitted periodically).
    #[builder(default)]
    pub id_msg: String,
    /// Connect text (greeting shown on connect).
    #[builder(default)]
    pub ctext: String,
    /// Information text (shown for INFO command).
    #[builder(default)]
    pub info_msg: String,
    /// Beacon text (broadcast on UI frames).
    #[builder(default)]
    pub btext: String,
    /// Short connect text for HF ports (to reduce traffic).
    #[builder(default)]
    pub hf_ctext: String,
    /// Send full CTEXT on every connect (not just the first).
    #[builder(default)]
    pub full_ctext: bool,
}

impl Default for BeaconConfig {
    fn default() -> Self {
        BeaconConfigBuilder::default().build().expect("default BeaconConfig is valid")
    }
}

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
    #[builder(default = "\"ubpq\".into()")]
    pub service_name: String,
    /// Tracing filter directive (e.g. `"info"`, `"ubpq=debug,tower=warn"`).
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

/// Security and authentication configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct SecurityConfig {
    /// Sysop password for privileged access.  Empty means disabled.
    #[builder(default)]
    pub sysop_password: String,
    /// Enable SRP-6a authentication for BBS user login (telnet/SSH).
    #[builder(default)]
    pub srp_enable_bbs: bool,
    /// Enable SRP-6a authentication for inter-node link setup.
    #[builder(default)]
    pub srp_enable_internode: bool,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        SecurityConfigBuilder::default().build().expect("default SecurityConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// TLS
// ---------------------------------------------------------------------------

/// TLS certificate configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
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
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct AprsStationConfig {
    /// APRS station callsign (`None` = APRS disabled).
    #[builder(default)]
    pub id: Option<station::Id>,
    /// Destination address for APRS packets (e.g. "APBPQR").
    #[builder(default = "String::from(\"APBPQR\")")]
    pub dest: String,
    /// APRS-IS server hostname.
    #[builder(default = "String::from(\"rotate.aprs2.net\")")]
    pub is_host: String,
    /// APRS-IS server port.
    #[builder(default = "14580")]
    pub is_port: u16,
    /// APRS-IS authentication passcode.
    #[builder(default)]
    pub is_passcode: Option<Passcode>,
    /// APRS-IS server-side filter string.
    #[builder(default)]
    pub is_filter: String,
    /// Beacon interval (seconds).
    #[builder(default = "1800")]
    pub beacon_interval: u32,
    /// Digipeater path for RF beacons.
    #[builder(default = "vec![String::from(\"WIDE1-1\"), String::from(\"WIDE2-1\")]")]
    pub beacon_path: Vec<String>,
    /// Digipeater path for IS-gated packets.
    #[builder(default)]
    pub gated_path: Vec<String>,
    /// Symbol table selector (primary '/' or alternate '\\').
    #[builder(default = "b'/'")]
    pub symbol_table: u8,
    /// Symbol code within the selected table.
    #[builder(default = "b'#'")]
    pub symbol_code: u8,
    /// Station latitude (decimal degrees, positive = north).
    #[builder(default)]
    pub lat: f64,
    /// Station longitude (decimal degrees, positive = east).
    #[builder(default)]
    pub lon: f64,
    /// Power/Height/Gain/Directivity string.
    #[builder(default)]
    pub phg: String,
    /// Status message included in APRS beacons.
    #[builder(default)]
    pub status_msg: String,
    /// Bitmask of port numbers on which to transmit APRS beacons.
    #[builder(default)]
    pub port_mask: u32,
    /// Receive-only mode (do not transmit beacons).
    #[builder(default)]
    pub rx_only: bool,
    /// TRACE-style alias entries for digipeating.
    #[builder(default = "vec![AprsPathAlias { call: String::from(\"WIDE\"), max_hops: 7 }]")]
    pub trace_calls: Vec<AprsPathAlias>,
    /// FLOOD-style alias entries for digipeating.
    #[builder(default)]
    pub flood_calls: Vec<AprsPathAlias>,
    /// Maximum tracked stations in the APRS database.
    #[builder(default = "5000")]
    pub max_stations: usize,
    /// Filesystem path to an APRS symbol icon sheet (PNG).
    #[builder(default)]
    pub icon_file: Option<String>,
    /// GPS source for position data.
    #[builder(default)]
    pub gps_source: Option<GpsSourceConfig>,
    /// Save APRS messages to disk.
    #[builder(default)]
    pub save_msgs: bool,
}

impl Default for AprsStationConfig {
    fn default() -> Self {
        AprsStationConfigBuilder::default().build().expect("default AprsStationConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// Mail / BBS
// ---------------------------------------------------------------------------

/// BBS and mail subsystem configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct MailConfig {
    /// Base directory for mail data files.
    #[builder(default = "String::from(\"./mail\")")]
    pub data_dir: String,
    /// Sysop callsigns for the BBS.
    #[builder(default)]
    pub sysop_calls: Vec<station::Id>,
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
}

impl Default for MailConfig {
    fn default() -> Self {
        MailConfigBuilder::default().build().expect("default MailConfig is valid")
    }
}

/// Message rejection and hold filters.
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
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
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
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
// Location
// ---------------------------------------------------------------------------

/// Station location and map configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct LocationConfig {
    /// Maidenhead locator string (e.g. "IO91wm") or "lat:lon".
    #[builder(default)]
    pub locator: String,
    /// Additional comment string for the node map.
    #[builder(default)]
    pub map_comment: String,
    /// Node map server URL.
    #[builder(default)]
    pub node_map_server: String,
    /// Chat map server URL.
    #[builder(default)]
    pub chat_map_server: String,
    /// Enable M0LTE map reporting.
    #[builder(default)]
    pub enable_m0lte_map: bool,
    /// Enable OARC API reporting.
    #[builder(default)]
    pub enable_oarc_api: bool,
}

impl Default for LocationConfig {
    fn default() -> Self {
        LocationConfigBuilder::default().build().expect("default LocationConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// Per-service configs (presence = enabled)
// ---------------------------------------------------------------------------

/// Telnet server configuration.
///
/// Present on [`StationConfig`] as `Option<TelnetConfig>` — `None` means
/// the telnet service is not configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelnetConfig {
    /// TCP bindings (host:port, optionally with TLS).
    pub tcp: Vec<services::TcpBinding>,
}

/// SSH server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshConfig {
    /// TCP bindings.
    pub tcp: Vec<services::TcpBinding>,
    /// Host key file path.  `None` defers to the server's default
    /// (a key persisted under the storage directory).
    pub host_key: Option<String>,
}

/// HTTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpConfig {
    /// TCP bindings.
    pub tcp: Vec<services::TcpBinding>,
    /// Enable WebSocket Remote Host Protocol.
    #[serde(default = "default_true")]
    pub rhp_enabled: bool,
}

/// SMTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmtpConfig {
    /// TCP bindings.
    pub tcp: Vec<services::TcpBinding>,
}

/// POP3 server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pop3Config {
    /// TCP bindings.
    pub tcp: Vec<services::TcpBinding>,
}

/// NNTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NntpConfig {
    /// TCP bindings.
    pub tcp: Vec<services::TcpBinding>,
}

/// IMAP4 server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImapConfig {
    /// TCP bindings.
    pub tcp: Vec<services::TcpBinding>,
}

/// Finger protocol server configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FingerConfig {
    /// TCP bindings.
    pub tcp: Vec<services::TcpBinding>,
}

/// FTP server configuration (read-only access to message store).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtpConfig {
    /// TCP bindings.
    pub tcp: Vec<services::TcpBinding>,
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
// WL2K (Winlink)
// ---------------------------------------------------------------------------

/// Winlink (WL2K) sysop reporting configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct Wl2kConfig {
    /// Enable WL2K sysop status reporting.
    #[builder(default)]
    pub enabled: bool,
    /// Station ID for WL2K reporting (may differ from node call).
    #[builder(default)]
    pub id: Option<station::Id>,
    /// Maidenhead grid square for WL2K (e.g. "IO91wm").
    #[builder(default)]
    pub grid: String,
}

impl Default for Wl2kConfig {
    fn default() -> Self {
        Wl2kConfigBuilder::default().build().expect("default Wl2kConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// UPnP
// ---------------------------------------------------------------------------

/// UPnP port-forwarding configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct UpnpConfig {
    /// Enable UPnP port forwarding.
    #[builder(default)]
    pub enabled: bool,
    /// Port mappings to request from the gateway.
    #[builder(default)]
    pub mappings: Vec<UpnpMapping>,
}

impl Default for UpnpConfig {
    fn default() -> Self {
        UpnpConfigBuilder::default().build().expect("default UpnpConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// Logging
// ---------------------------------------------------------------------------

/// Logging and diagnostics configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct LoggingConfig {
    /// Log all AX.25 connects (not just L4).
    #[builder(default)]
    pub log_all_connects: bool,
    /// Log L4 transport connects.
    #[builder(default)]
    pub log_l4_connects: bool,
    /// Save monitor output to file.
    #[builder(default)]
    pub mon_to_file: bool,
    /// Enable ADIF logging.
    #[builder(default)]
    pub adif_enabled: bool,
    /// Save MHeard data.
    #[builder(default)]
    pub save_mh: bool,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        LoggingConfigBuilder::default().build().expect("default LoggingConfig is valid")
    }
}

// ---------------------------------------------------------------------------
// Top-level station config
// ---------------------------------------------------------------------------

/// Hierarchical station configuration.
///
/// The canonical configuration type for the ubpq node.  Parsed from KDL
/// by the `ubpq-config` crate; the migration tool in `ubpq-migrate-cfg`
/// converts legacy BPQ32 `.cfg` files into this structure.
#[derive(Debug, Clone, Serialize, Deserialize, Builder)]
#[builder(build_fn(error = "ConfigBuildError"), setter(into))]
#[serde(default)]
pub struct StationConfig {
    /// Station identity.
    #[builder(default)]
    pub identity: IdentityConfig,
    /// Beacon and identification messages.
    #[builder(default)]
    pub beacons: BeaconConfig,
    /// All services offered by this station.
    ///
    /// `None` means the configuration named no services; the binary
    /// decides what that means (noded applies
    /// [`services::ServicesConfig::station_defaults`]; the usrv
    /// daemon rejects configured services).
    #[builder(default)]
    pub services: Option<services::ServicesConfig>,
    /// Relay port configuration (`None` = disabled).
    #[builder(default)]
    pub relay: Option<RelayConfig>,
    /// OpenTelemetry and logging.
    #[builder(default)]
    pub telemetry: TelemetryConfig,
    /// Security and authentication.
    #[builder(default)]
    pub security: SecurityConfig,
    /// TLS certificate configuration.
    #[builder(default)]
    pub tls: TlsConfig,
    /// Storage paths.
    #[builder(default)]
    pub storage: StorageConfig,
    /// APRS configuration.
    #[builder(default)]
    pub aprs: AprsStationConfig,
    /// Mail/BBS subsystem (`None` = BBS disabled).
    #[builder(default)]
    pub mail: Option<MailConfig>,
    /// Station location and map.
    #[builder(default)]
    pub location: LocationConfig,
    /// Winlink reporting.
    #[builder(default)]
    pub wl2k: Wl2kConfig,
    /// UPnP port forwarding.
    #[builder(default)]
    pub upnp: UpnpConfig,
    /// Logging and diagnostics.
    #[builder(default)]
    pub logging: LoggingConfig,

    // --- Fields that don't fit neatly into a sub-config ---
    /// Enable the node service (command interface).
    #[builder(default = "true")]
    pub node_enabled: bool,
    /// Enable the HOST command.
    #[builder(default)]
    pub host_cmd_enabled: bool,
    /// Auto-save configuration on shutdown.
    #[builder(default)]
    pub autosave: bool,
    /// Simple mode (reduced command set).
    #[builder(default)]
    pub simple: bool,
    /// Internal buffer limit.
    #[builder(default = "999")]
    pub buffers: u16,
    /// MQTT integration.
    #[builder(default)]
    pub mqtt: Option<MqttConfig>,
    /// ISP gateway configuration.
    #[builder(default)]
    pub isp: IspConfig,

    /// TNC emulator port configurations.
    #[builder(default)]
    pub tnc_emu: Vec<TncEmuPortConfig>,
    /// Embedded config blocks for sub-applications.
    #[builder(default)]
    pub embedded_configs: std::collections::HashMap<String, String>,
}

impl Default for StationConfig {
    fn default() -> Self {
        StationConfigBuilder::default().build().expect("default StationConfig is valid")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_station_config_has_sensible_values() {
        let sc = StationConfig::default();
        assert!(sc.identity.node_id.is_none());
        // A config that names no services stays honest: the binary
        // decides what "no services" means (noded applies the
        // station defaults; the daemon requires the absence).
        assert!(sc.services.is_none());
        assert!(sc.telemetry.otlp_endpoint.is_none());
        assert!(sc.security.sysop_password.is_empty(), "default sysop_password should be empty");
        assert_eq!(sc.storage.sqlite_data_dir, "./data");
        assert_eq!(sc.aprs.dest, "APBPQR");
        assert!(sc.mail.is_none());
    }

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
    fn station_config_serde_roundtrip() {
        let mut sc = StationConfig::default();
        sc.identity.node_id = Some(station::Id::parse("VK2DOT").unwrap());
        let svc = sc.services.get_or_insert_with(Default::default);
        svc.chat = Some(ChatConfig { welcome: "Hi".into(), ..ChatConfig::default() });

        let json = serde_json::to_string(&sc).unwrap();
        let back: StationConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.identity.node_id.as_ref().unwrap().to_string(), "VK2DOT");
        assert!(back.services.as_ref().unwrap().chat.is_some());
    }

    #[test]
    fn builder_with_defaults_matches_default_impl() {
        let from_default = StationConfig::default();
        let from_builder = StationConfigBuilder::default().build().unwrap();
        // Spot-check key fields.
        assert_eq!(
            from_default
                .services
                .as_ref()
                .and_then(|s| s.telnet.as_ref())
                .map(|t| t.tcp[0].addr.port()),
            from_builder
                .services
                .as_ref()
                .and_then(|s| s.telnet.as_ref())
                .map(|t| t.tcp[0].addr.port())
        );
        assert_eq!(from_default.security.sysop_password, from_builder.security.sysop_password);
        assert_eq!(from_default.buffers, from_builder.buffers);
        assert!(from_default.node_enabled);
        assert!(from_builder.node_enabled);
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
