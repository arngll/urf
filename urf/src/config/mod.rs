// SPDX-License-Identifier: ISC

//! KDL configuration support for the ubbnode packet node.
//!
//! [`parse_kdl_station_config_for`] is the primary entry point, parsing a KDL
//! string into a [`Config`].
//!
//! Configuration data types for the ubbnode node.
//!
//! The sub-configs a station's configuration is composed of.  The
//! root type that holds them is [`Config`].
//!
//! The [`services`] submodule contains address and service types for the
//! unified service hierarchy.
//! Design: [services-config](/docs/stationd/design/services-config.md)

mod kdl_parse;
pub mod reference;
#[cfg(test)]
mod render;
pub mod schema;
pub mod services;
pub mod summary;
pub mod tnc;
pub mod ttylinkd;

use std::path::PathBuf;
use std::time::Duration;

pub(crate) use crate::types::geo::Position;
use crate::types::message;
use crate::types::{port, station};
use kdl::KdlDocument;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("I/O error reading config: {0}")]
    Io(#[from] std::io::Error),
    #[error("line {line}: {message}")]
    Parse { line: usize, message: String },
    #[error("missing required parameter: {0}")]
    Missing(String),
    #[error("invalid value for {key}: '{value}' ({reason})")]
    InvalidValue { key: String, value: String, reason: String },
    #[error(transparent)]
    Schema(#[from] crate::kdl::schema::Mismatches),
    #[error("configuration has sections another binary reads:\n  {}", .0.join("\n  "))]
    Misplaced(Vec<String>),
}

impl From<crate::kdl::Invalid> for ConfigError {
    fn from(invalid: crate::kdl::Invalid) -> Self {
        Self::InvalidValue { key: invalid.key, value: invalid.value, reason: invalid.reason }
    }
}

/// What a binary was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run,
    Check,
    AddSysop(station::Callsign),
}

pub struct Invocation {
    pub command: Command,
    pub config_path: String,
    pub reader: schema::Owner,
}

impl Invocation {
    pub fn parse(
        args: impl IntoIterator<Item = String>,
        default_path: &str,
        reader: schema::Owner,
    ) -> Result<Self, lexopt::Error> {
        use lexopt::prelude::*;
        let mut parser = lexopt::Parser::from_args(args);
        let mut command = Command::Run;
        let mut config_path = None;
        while let Some(arg) = parser.next()? {
            match arg {
                Long("check") => command = Command::Check,
                Long("add-sysop") => {
                    let call = parser.value()?.string()?;
                    let operator = station::Callsign::of(&call).map_err(|e| {
                        lexopt::Error::Custom(format!("{call} is no callsign: {e}").into())
                    })?;
                    command = Command::AddSysop(operator);
                }
                Value(path) if config_path.is_none() => config_path = Some(path.string()?),
                other => return Err(other.unexpected()),
            }
        }
        Ok(Self {
            command,
            config_path: config_path.unwrap_or_else(|| default_path.to_string()),
            reader,
        })
    }

    pub fn load(&self) -> anyhow::Result<Box<Config>> {
        let content = std::fs::read_to_string(&self.config_path).map_err(|e| {
            anyhow::anyhow!("Failed to read config file '{}': {e}", self.config_path)
        })?;
        Ok(parse_kdl_station_config_for(&content, self.reader)
            .map_err(|e| anyhow::anyhow!("Failed to parse config: {e}"))?
            .finalize(std::path::Path::new(&self.config_path)))
    }
}

#[cfg(test)]
pub(crate) fn parse_kdl_station_config(input: &str) -> Result<ParsedConfig, ConfigError> {
    parse_kdl_station_config_for(input, schema::Owner::Either)
}

/// The same, refusing the sections `reader` does not read: every
/// section a binary does not consume is a configuration error, not a
/// warning, since ignoring it would leave the operator believing a
/// service is running.
pub fn parse_kdl_station_config_for(
    input: &str,
    reader: schema::Owner,
) -> Result<ParsedConfig, ConfigError> {
    let doc = document(input)?;
    // The schema is the boundary: a file that does not match it is
    // rejected before anything is built from it.
    schema::validate(input, &doc)?;
    let elsewhere = schema::misplaced(input, &doc, reader);
    if !elsewhere.is_empty() {
        return Err(ConfigError::Misplaced(elsewhere));
    }
    kdl_parse::parse_station_config(&doc).map(ParsedConfig)
}

fn document(input: &str) -> Result<KdlDocument, ConfigError> {
    input.parse().map_err(|e: kdl::KdlError| {
        let first = e.diagnostics.first();
        let line = first
            .map_or(0, |d| input[..d.span.offset().min(input.len())].matches('\n').count() + 1);
        let message = match first {
            Some(d) => d.to_string(),
            None => e.to_string(),
        };
        ConfigError::Parse { line, message: format!("KDL parse error: {message}") }
    })
}

pub fn parse_kdl_ttylinkd_config(
    input: &str,
) -> Result<crate::config::ttylinkd::Config, ConfigError> {
    let doc = document(input)?;
    schema::validate_against(input, &doc, &schema::TTYLINKD)?;
    kdl_parse::parse_ttylinkd_config(&doc)
}

/// A parsed but not yet finalized station configuration.
///
/// Produced by [`parse_kdl_station_config_for`].  Call [`finalize`](Self::finalize)
/// with the config file path to inject `config_file_path` and derive
/// `data_dir`, then get back a `Box<Config>`.
pub struct ParsedConfig(Config);

impl ParsedConfig {
    /// Finalize the config: inject the config file path, derive `data_dir`
    /// from it, and return an immutable boxed config.
    pub(crate) fn finalize(mut self, config_path: &std::path::Path) -> Box<Config> {
        let abs = config_path.canonicalize().unwrap_or_else(|_| config_path.to_path_buf());
        self.0.storage.config_file_path = Some(abs.clone());
        let dir = abs.parent().map_or_else(|| ".".into(), std::path::Path::to_path_buf);
        self.0.storage.data_dir = dir;
        Box::new(self.0)
    }

    /// Access the inner config without finalization (for tests and tools
    /// that don't need path injection).
    #[cfg(test)]
    pub(crate) fn into_config(self) -> Config {
        self.0
    }
}

/// Per-sender/recipient/BBS lifetime override for bulletin housekeeping.
///
/// Used for `lifetime_from`, `lifetime_to`, and `lifetime_at` config entries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LifetimeOverride {
    /// Callsign to match.
    pub call: String,
    /// Lifetime in days.
    pub days: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumString, strum::VariantNames)]
#[strum(serialize_all = "lowercase")]
pub enum Security {
    None,
    StartTls,
    Tls,
}

impl Security {
    pub(crate) fn for_port(port: u16) -> Self {
        match port {
            465 | 995 => Self::Tls,
            _ => Self::StartTls,
        }
    }
}

/// ISP email gateway configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IspConfig {
    pub smtp: Option<SmtpAccount>,
    pub pop3: Option<Pop3Account>,
    /// Enable Gmail-specific workarounds.
    pub gmail_mode: bool,
    /// Local domain for email addresses.
    pub my_domain: String,
    /// Interval between POP3 poll cycles.
    pub poll_interval: Duration,
    /// Remote email address for gateway.
    pub remote_email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpAccount {
    /// SMTP server hostname for outbound mail.
    pub host: String,
    /// SMTP server port (typically 25, 465, or 587).
    pub port: u16,
    pub security: Security,
    /// The account AUTH LOGIN names; without one the server is not
    /// asked to authenticate.
    pub login: Option<Credentials>,
    /// Hostname to use in EHLO command.
    pub ehlo_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pop3Account {
    /// POP3 server hostname for inbound mail.
    pub host: String,
    /// POP3 server port (typically 110 or 995).
    pub port: u16,
    pub security: Security,
    /// The account the maildrop is opened with.
    pub login: Credentials,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    pub name: String,
    pub password: String,
}

/// Configuration for a chat inter-node link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLinkConfig {
    /// Remote station callsign.
    pub remote: station::Id,
    /// Local alias for this link.
    pub alias: Option<crate::types::netrom::Alias>,
}

/// Configuration for the relay port (Winlink/PAT gateway service).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConfig {
    pub tcp: services::Bindings,
    /// Send a warning message when the CMS is unavailable.
    pub fallback_to_relay: bool,
    pub authenticate: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FilterResult {
    #[default]
    Accept,
    Reject,
    Hold,
}

/// FBB-style filter rule from config.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FbbFilterConfig {
    pub action: FilterResult,
    pub msg_type: Option<message::Type>,
    pub from: Option<String>,
    pub at: Option<String>,
    pub to: Option<String>,
    pub bid: Option<String>,
    pub min_len: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Forwarding {
    #[default]
    Fbb,
    Mbl {
        ctrl_z: bool,
    },
}

/// How a forwarding session reaches its partner.
///
/// A BBS on the same channel is an AX.25 link; one the network knows a
/// route to is a NET/ROM circuit.  Which it is belongs beside the
/// partner's callsign, not in the code that dials (usrv-bdz).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ForwardVia {
    /// A NET/ROM circuit, routed by packetd.  What a partner with no
    /// address of its own is assumed to be.
    #[default]
    Netrom,
    /// A connected-mode AX.25 link on a port, through digipeaters where
    /// there are any.
    Ax25 {
        /// The port to call on.
        port: port::Name,
        /// Digipeaters to route through, in order.
        via: Vec<station::Id>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbtpPartner {
    pub password: crate::types::abtp::Password,
    pub id: Option<station::Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a band is HHMM-HHMM, UTC")]
pub struct NotATimeBand;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeBand {
    pub start: jiff::civil::Time,
    pub end: jiff::civil::Time,
}

impl TimeBand {
    pub(crate) fn contains(&self, at: jiff::civil::Time) -> bool {
        let minute = jiff::civil::time(at.hour(), at.minute(), 0, 0);
        if self.start <= self.end {
            self.start <= minute && minute <= self.end
        } else {
            self.start <= minute || minute <= self.end
        }
    }

    pub fn admits(&self, now: jiff::Timestamp) -> bool {
        self.contains(now.to_zoned(jiff::tz::TimeZone::UTC).time())
    }

    pub fn parse(band: &str) -> Result<Self, NotATimeBand> {
        let (start, end) = band.split_once('-').ok_or(NotATimeBand)?;
        Self::hhmm(start, end)
    }

    pub fn hhmm(start: &str, end: &str) -> Result<Self, NotATimeBand> {
        let hhmm =
            |s: &str| (s.len() == 4).then(|| jiff::civil::Time::strptime("%H%M", s).ok()).flatten();
        Ok(Self { start: hhmm(start).ok_or(NotATimeBand)?, end: hhmm(end).ok_or(NotATimeBand)? })
    }
}

pub const DEFAULT_MAX_FBB_BLOCK_SIZE: usize = 10_000;

/// A BBS a partner takes mail AT: one by name, or every one whose name
/// begins as this does (`VK*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtCall {
    Named(crate::types::message::At),
    Prefix(String),
}

/// The text of an `at_calls` item names no BBS.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a BBS or the start of one")]
pub struct NotAnAtCall(pub String);

impl std::str::FromStr for AtCall {
    type Err = NotAnAtCall;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.split_once('*') {
            Some((start, _)) => Ok(Self::Prefix(start.to_ascii_uppercase())),
            None => crate::types::message::At::new(text)
                .map(Self::Named)
                .ok_or_else(|| NotAnAtCall(text.to_owned())),
        }
    }
}

impl std::fmt::Display for AtCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Named(at) => write!(f, "{at}"),
            Self::Prefix(start) => write!(f, "{start}*"),
        }
    }
}

/// Configuration for a mail forwarding remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardRemoteConfig {
    /// Remote station identifier (required for routing).
    pub id: station::Id,
    /// How to reach the partner when it is time to forward.
    pub via: ForwardVia,
    pub abtp: Option<AbtpPartner>,
    /// Whether forwarding to this remote is enabled.
    pub enabled: bool,
    /// Callsigns to forward TO (personal messages).
    pub to_calls: Vec<crate::types::message::Recipient>,
    /// BBSs to forward AT, by name or by the start of one.
    pub at_calls: Vec<AtCall>,
    /// Hierarchical address patterns for bulletins.
    pub ha_patterns: Vec<String>,
    /// Hierarchical address patterns for personal messages.
    pub ha_patterns_personal: Vec<String>,
    /// Forwarding interval (`None` = never on the timer).
    pub fwd_interval: Option<Duration>,
    /// Reverse forwarding interval (`None` = same as fwd_interval).
    pub rev_fwd_interval: Option<Duration>,
    /// Whether this partner initiates reverse forwarding.
    pub reverse_flag: bool,
    /// Maximum FBB block size.
    pub max_fbb_block_size: usize,
    pub forwarding: Forwarding,
    /// Whether B1 (LZH) compression is allowed.
    pub allow_b1: bool,
    /// Whether B2 (binary compressed) protocol is allowed.
    pub allow_b2: bool,
    /// Only forward personal messages to this partner.
    pub personal_only: bool,
    /// Forward new messages immediately (don't wait for interval timer).
    pub send_new: bool,
    /// Connect timeout.
    pub con_timeout: Duration,
    /// Hierarchical address of this BBS partner (for routing decisions).
    pub hierarchical_address: Option<crate::types::ha::Address>,
    /// Forwarding time bands.
    /// Forwarding only occurs during these time windows (empty = always forward).
    pub fwd_times: Vec<TimeBand>,
    /// Connect script lines.
    pub connect_script: Vec<String>,
}

impl ForwardRemoteConfig {
    pub fn new(id: station::Id) -> Self {
        Self {
            id,
            via: ForwardVia::default(),
            forwarding: Forwarding::default(),
            abtp: None,
            enabled: true,
            to_calls: Vec::new(),
            at_calls: Vec::new(),
            ha_patterns: Vec::new(),
            ha_patterns_personal: Vec::new(),
            fwd_interval: Some(Duration::from_secs(3600)),
            rev_fwd_interval: None,
            reverse_flag: false,
            max_fbb_block_size: DEFAULT_MAX_FBB_BLOCK_SIZE,
            allow_b1: false,
            allow_b2: false,
            personal_only: false,
            send_new: false,
            con_timeout: Duration::from_secs(120),
            hierarchical_address: None,
            fwd_times: Vec::new(),
            connect_script: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Identity
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetromStation {
    pub id: station::Id,
    pub routes: Vec<NetromRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetromRoute {
    pub neighbour: station::Id,
    pub port: port::Name,
    pub quality: u8,
    pub inp3: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoseStation {
    pub callsign: station::Id,
    pub addresses: Vec<crate::types::rose::Address>,
    pub routes: Vec<RoseRoute>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoseDigits(u8);

impl RoseDigits {
    pub const fn new(digits: u8) -> Option<Self> {
        if digits <= 10 { Some(Self(digits)) } else { None }
    }

    pub const fn get(self) -> u8 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoseRoute {
    pub prefix: crate::types::rose::Address,
    pub digits: RoseDigits,
    pub neighbour: station::Id,
    pub port: port::Name,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortIdentity {
    pub name: port::Name,
    pub callsign: Option<station::Id>,
    pub digipeat: Vec<station::Id>,
}

/// Station identity: callsigns, aliases, and unique identifiers.
#[derive(Debug, Clone, PartialEq)]
pub struct StationConfig {
    /// The station's ID.
    pub id: station::Id,
    /// The connect text sent to a caller, when there is one.
    pub ctext: Option<String>,
    /// What the INFO command shows.
    pub info: String,
    /// The Maidenhead locator.
    pub locator: String,
    pub position: Option<Position>,
    pub password_hash: argon2::Params,
    pub max_data_wait: std::time::Duration,
}

impl StationConfig {
    pub fn new(id: station::Id) -> Self {
        Self {
            id,
            ctext: None,
            info: String::new(),
            locator: String::new(),
            position: None,
            password_hash: argon2::Params::DEFAULT,
            max_data_wait: std::time::Duration::from_millis(20),
        }
    }
}

// ---------------------------------------------------------------------------
// packetd
// ---------------------------------------------------------------------------

/// Where packetd serves the session interface.
///
/// Naming it attaches the station to packetd, so calls reach the
/// air and callers reach the station's services.  Naming none leaves
/// the station unattached: the local services still work, and radio
/// calls are refused honestly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TncConfig {
    /// The gRPC endpoint packetd listens on, `http://host:port`.
    pub address: tnc::Address,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionsConfig {
    pub address: crate::listen::Listen,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatConfig {
    /// Where chat answers callers: its own AX.25 callsign, its
    /// NET/ROM alias, or both.  Empty means chat is reachable only
    /// by command from the node.
    pub address: Vec<services::Address>,
    /// Welcome message shown when a user joins chat.
    pub welcome: String,
    /// Inter-node chat links.
    pub links: Vec<ChatLinkConfig>,
}

// ---------------------------------------------------------------------------
// CONVERS
// ---------------------------------------------------------------------------

/// The CONVERS conference.
///
/// Presence in [`ServicesConfig`](services::ServicesConfig) means the
/// conference is offered.  `None` = no conference.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConversConfig {
    /// Where callers reach the conference: its own AX.25 station ID,
    /// its NET/ROM alias, or both.  Empty means the conference is
    /// reachable only by command from the node.
    pub address: Vec<services::Address>,
    /// This host's name, as it goes on the wire.  `None` takes the
    /// station's callsign.
    pub host: Option<String>,
    /// Channel numbers a name is accepted for.
    pub channels: std::collections::BTreeMap<String, u32>,
    /// The other conference hosts this one links to.
    pub links: Vec<station::Id>,
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Security / Authentication
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// TLS
// ---------------------------------------------------------------------------

/// How the station's internet-facing servers present TLS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
    /// A certificate chain and its private key, from PEM files.
    Pem { cert: std::path::PathBuf, key: std::path::PathBuf },
    /// A self-signed certificate generated at start.
    SelfSigned,
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

/// Storage path configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageConfig {
    /// Path to the main config file (set at startup, not from config file).
    pub config_file_path: Option<PathBuf>,
    /// Base data directory for logs and runtime data.
    pub data_dir: PathBuf,
    /// Directory for SQLite database files.
    pub sqlite_data_dir: PathBuf,
}

impl StorageConfig {
    /// Whether the station keeps its databases in memory, which
    /// `sqlite_data_dir ":memory:"` asks for.
    pub fn in_memory(&self) -> bool {
        self.sqlite_data_dir == std::path::Path::new(":memory:")
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self { config_file_path: None, data_dir: ".".into(), sqlite_data_dir: "./data".into() }
    }
}

// ---------------------------------------------------------------------------
// APRS
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AprsConfig {
    pub address: tnc::Address,
    /// Filesystem path to an APRS symbol icon sheet (PNG).
    pub icon_file: Option<String>,
}

// ---------------------------------------------------------------------------
// Mail / BBS
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailBeaconConfig {
    pub every: Duration,
    pub ports: Vec<port::Name>,
    pub headers: bool,
    pub mail_for: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintConfig {
    /// Housekeeping interval.
    pub interval: Duration,
    pub packet_log_days: Option<u32>,
}

impl Default for MaintConfig {
    fn default() -> Self {
        Self { interval: Duration::from_secs(24 * 3600), packet_log_days: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lifetimes {
    pub personal: u32,
    pub bulletin: u32,
    pub traffic: u32,
    pub bid: u32,
    pub max_age: u32,
    pub from: Vec<LifetimeOverride>,
    pub to: Vec<LifetimeOverride>,
    pub at: Vec<LifetimeOverride>,
}

impl Default for Lifetimes {
    fn default() -> Self {
        Self {
            personal: 30,
            bulletin: 30,
            traffic: 30,
            bid: 60,
            max_age: 30,
            from: Vec::new(),
            to: Vec::new(),
            at: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listeners {
    pub smtp: Option<SmtpConfig>,
    pub pop3: Option<Pop3Config>,
    pub nntp: Option<NntpConfig>,
    pub imap: Option<ImapConfig>,
    pub ftp: Option<FtpConfig>,
}

impl Listeners {
    fn listening(&self) -> [Option<&[services::TcpBinding]>; 5] {
        [
            self.smtp.as_ref().map(|s| &*s.tcp),
            self.pop3.as_ref().map(|s| &*s.tcp),
            self.nntp.as_ref().map(|s| &*s.tcp),
            self.imap.as_ref().map(|s| &*s.tcp),
            self.ftp.as_ref().map(|s| &*s.tcp),
        ]
    }
}

/// Where a White Pages broadcast is sent, written `TO` or `TO@BBS`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WpAddress {
    pub to: message::Recipient,
    pub at: Option<message::At>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("expected TO or TO@BBS")]
pub struct NotAnAddress;

impl std::str::FromStr for WpAddress {
    type Err = NotAnAddress;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (to, at) = match text.split_once('@') {
            Some((to, at)) => (to, Some(message::At::new(at).ok_or(NotAnAddress)?)),
            None => (text, None),
        };
        let to = to.trim();
        if to.is_empty() || to.contains(char::is_whitespace) {
            return Err(NotAnAddress);
        }
        Ok(Self { to: to.into(), at })
    }
}

impl std::fmt::Display for WpAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.at {
            Some(at) => write!(f, "{}@{at}", self.to),
            None => write!(f, "{}", self.to),
        }
    }
}

/// BBS and mail subsystem configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailConfig {
    /// Base directory for mail data files.
    pub data_dir: PathBuf,
    pub srp: bool,
    /// Where `O` reaches a person: the address the station's talk
    /// service answers at.  Absent, `O` says the station has none.
    pub operator: Option<station::Id>,
    /// OTP keyphrase for BBS AUTH command (`None` = OTP disabled).
    pub otp_keyphrase: Option<String>,
    /// Enable White Pages directory.
    pub wp_enabled: bool,
    /// Where the White Pages broadcast goes; nowhere when empty.
    pub wp_broadcast_to: Vec<WpAddress>,
    pub lifetimes: Lifetimes,
    pub maint: Option<MaintConfig>,
    pub beacon: Option<MailBeaconConfig>,
    /// This station's own hierarchical address, which says what area a
    /// bulletin has reached.
    pub hierarchical_address: Option<crate::types::ha::Address>,
    /// Use 4-character continent codes in hierarchical address routing.
    pub four_char_continents: bool,
    /// Allow personal messages to be forwarded to multiple BBSes.
    pub forward_personal_to_many: bool,
    /// Send SYS-type messages to SYSOP callsign.
    pub sys_messages_to_sysop: bool,
    /// Forward partner configurations.
    pub forward_remotes: Vec<ForwardRemoteConfig>,
    /// Message rejection filters.
    pub filters: MailFilterConfig,
    /// AutoFWD (dynamic forwarding path selection).
    pub autofwd: AutofwdConfig,
    /// Where the BBS answers callers.
    pub address: Vec<services::Address>,
    pub listeners: Listeners,
    /// Where ABTP forwarding partners are answered.
    pub abtp: Option<services::AbtpService>,
}

impl Default for MailConfig {
    fn default() -> Self {
        Self {
            data_dir: "./mail".into(),
            srp: false,
            operator: None,
            otp_keyphrase: None,
            wp_enabled: false,
            wp_broadcast_to: Vec::new(),
            lifetimes: Lifetimes::default(),
            maint: None,
            beacon: None,
            hierarchical_address: None,
            four_char_continents: false,
            forward_personal_to_many: false,
            sys_messages_to_sysop: false,
            forward_remotes: Vec::new(),
            filters: MailFilterConfig::default(),
            autofwd: AutofwdConfig::default(),
            address: Vec::new(),
            listeners: Listeners::default(),
            abtp: None,
        }
    }
}

/// Message rejection and hold filters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailFilterConfig {
    /// Reject messages from these senders.
    pub rej_from: Vec<String>,
    /// Reject messages to these recipients.
    pub rej_to: Vec<String>,
    /// Reject messages at (via) these BBSes.
    pub rej_at: Vec<String>,
    /// Reject messages with these BIDs.
    pub rej_bid: Vec<String>,
    /// Hold messages from these senders.
    pub hold_from: Vec<String>,
    /// Hold messages to these recipients.
    pub hold_to: Vec<String>,
    /// Hold messages at (via) these BBSes.
    pub hold_at: Vec<String>,
    /// Hold messages with these BIDs.
    pub hold_bid: Vec<String>,
    /// Bad word list for content filtering.
    pub bad_words: Vec<String>,
    /// Filter WP bulletins.
    pub filter_wp_bulls: bool,
    /// Don't validate the FROM callsign.
    pub dont_check_from_call: bool,
    /// Refuse all bulletin messages.
    pub refuse_bulls: bool,
    /// FBB-style filter rules.
    pub fbb_filters: Vec<FbbFilterConfig>,
}

/// Automatic forwarding configuration (HADR algorithm).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutofwdConfig {
    /// Enable automatic forward partner selection.
    pub enabled: bool,
    /// Reselection interval.
    pub reselect_interval: Duration,
}

impl Default for AutofwdConfig {
    fn default() -> Self {
        Self { enabled: false, reselect_interval: Duration::from_secs(3600) }
    }
}

// ---------------------------------------------------------------------------
// Per-service configs (presence = enabled)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, strum::EnumString, strum::VariantNames)]
#[strum(serialize_all = "lowercase")]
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

/// Telnet server configuration.
///
/// Present on [`services::ServicesConfig`] as `Option<TelnetConfig>` — `None` means
/// the telnet service is not configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelnetConfig {
    /// TCP bindings (host:port, optionally with TLS).
    pub tcp: services::Bindings,
    pub transmit: Transmit,
}

/// SSH server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
    /// Host key file path.  `None` defers to the server's default
    /// (a key persisted under the storage directory).
    pub host_key: Option<PathBuf>,
    pub transmit: Transmit,
}

/// HTTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
    /// Enable WebSocket Remote Host Protocol.
    pub rhp_enabled: bool,
}

/// SMTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// POP3 server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pop3Config {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// NNTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NntpConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// IMAP4 server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImapConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// Finger protocol server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
}

/// FTP server configuration (read-only access to message store).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtpConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
    /// Passive port range for data connections.
    pub passive_ports: (u16, u16),
}

impl FtpConfig {
    /// Default passive port range for FTP data connections.
    pub(crate) fn default_passive_ports() -> (u16, u16) {
        (49152, 65535)
    }
}

// ---------------------------------------------------------------------------
// AGW
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// UPnP
// ---------------------------------------------------------------------------

/// UPnP port-forwarding configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpnpConfig {}

// ---------------------------------------------------------------------------
// Top-level station config
// ---------------------------------------------------------------------------

// ── Station configuration ────────────────────────────────────────

/// Hierarchical station configuration.
///
/// The canonical configuration type for the ubbnode node, parsed from KDL
/// by `crate::config`.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The station: its callsigns, texts and locator.
    pub station: StationConfig,
    pub netrom: Option<NetromStation>,
    pub rose: Option<RoseStation>,
    pub arngll: Option<crate::types::arngll::Address>,
    pub ports: Vec<PortIdentity>,
    pub tls: Option<Tls>,
    /// Where packetd is (`None` = unattached).
    pub tnc: Option<TncConfig>,
    pub sessions: Option<SessionsConfig>,
    pub daemon: Option<DaemonConfig>,
    /// All services offered by this station.
    ///
    /// `None` means the configuration named no services; the binary
    /// decides what that means (ubbnode applies
    /// [`ServicesConfig::station_defaults`](services::ServicesConfig::station_defaults); the stationd
    /// daemon rejects configured services).
    pub services: Option<services::ServicesConfig>,
    /// OpenTelemetry and logging.
    pub telemetry: crate::telemetry::TelemetryConfig,
    /// Storage paths.
    pub storage: StorageConfig,
    /// ISP gateway configuration.
    pub isp: Option<IspConfig>,
}

impl Config {
    #[cfg(any(test, feature = "test-util"))]
    pub fn new(station: StationConfig) -> Self {
        Self {
            station,
            netrom: None,
            rose: None,
            arngll: None,
            ports: Vec::new(),
            tls: None,
            tnc: None,
            sessions: None,
            daemon: None,
            services: None,
            telemetry: crate::telemetry::TelemetryConfig::default(),
            storage: StorageConfig::default(),
            isp: None,
        }
    }

    /// The BBS, when the station runs one.
    pub fn mail(&self) -> Option<&MailConfig> {
        self.services.as_ref()?.bbs.as_ref()
    }

    pub fn bbs_id(&self) -> &station::Id {
        self.mail()
            .and_then(|mail| {
                mail.address.iter().find_map(|a| match a {
                    services::Address::Ax25 { id, .. } => Some(id),
                    _ => None,
                })
            })
            .unwrap_or(&self.station.id)
    }

    /// The APRS service, when the station runs one.
    pub fn aprs(&self) -> Option<&AprsConfig> {
        self.services.as_ref()?.aprs.as_ref()
    }

    /// The node's NET/ROM alias: the first alias its node service is
    /// advertised under, when it has one.
    pub fn node_alias(&self) -> Option<&crate::types::netrom::Alias> {
        self.services.as_ref()?.node.as_ref()?.address.iter().find_map(|a| match a {
            services::Address::Netrom { alias, .. } => Some(alias),
            _ => None,
        })
    }

    /// The callsign the node answers on over AX.25, which is what a call
    /// it places for a caller goes out as.
    pub fn node_ax25_callsign(&self) -> Option<&station::Id> {
        self.services.as_ref()?.node.as_ref()?.ax25_callsign()
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn station_defaults_serve_telnet_ssh_http() {
        let svc = services::ServicesConfig::station_defaults();
        assert_eq!(svc.telnet.as_ref().unwrap().tcp[0].addr.port(), 8010);
        assert_eq!(svc.ssh.as_ref().unwrap().tcp[0].addr.port(), 8022);
        assert_eq!(svc.http.as_ref().unwrap().tcp[0].addr.port(), 8080);
        assert!(svc.chat.is_none());
        assert!(svc.bbs.is_none());
    }

    #[test]
    fn mail_config_defaults() {
        let mail = MailConfig::default();
        assert_eq!(mail.lifetimes.personal, 30);
        assert_eq!(mail.lifetimes.bulletin, 30);
        assert_eq!(mail.lifetimes.traffic, 30);
        assert_eq!(mail.lifetimes.bid, 60);
        assert_eq!(mail.maint, None, "no maint stanza, so no maintenance");
        assert_eq!(mail.data_dir, std::path::Path::new("./mail"));
    }

    // ── FtpConfig::default_passive_ports ─────────────────────────

    mod properties {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn a_time_band_parses_back(sh in 0u8..24, sm in 0u8..60, eh in 0u8..24, em in 0u8..60) {
                let text = format!("{sh:02}{sm:02}-{eh:02}{em:02}");
                let band = TimeBand::parse(&text).unwrap();
                prop_assert_eq!(
                    (band.start.hour(), band.start.minute(), band.end.hour(), band.end.minute()),
                    (sh as i8, sm as i8, eh as i8, em as i8)
                );
                prop_assert_eq!(band.start.second(), 0);
                prop_assert_eq!(band.end.second(), 0);
            }

            #[test]
            fn any_text_is_a_time_band_or_is_refused(text in any::<String>(), shaped in "[0-9]{4}-[0-9]{4}") {
                let _ = TimeBand::parse(&text);
                if let Ok(band) = TimeBand::parse(&shaped) {
                    prop_assert_eq!(
                        format!(
                            "{:02}{:02}-{:02}{:02}",
                            band.start.hour(),
                            band.start.minute(),
                            band.end.hour(),
                            band.end.minute()
                        ),
                        shaped
                    );
                }
            }
        }
    }

    fn band(text: &str) -> TimeBand {
        TimeBand::parse(text).unwrap()
    }

    fn at(hour: i8, minute: i8, second: i8) -> jiff::civil::Time {
        jiff::civil::time(hour, minute, second, 0)
    }

    #[test]
    fn a_band_holds_its_first_and_last_minutes_and_those_between() {
        let morning = band("0800-1000");
        let held = [(7, 59, 59), (8, 0, 0), (9, 30, 0), (10, 0, 59), (10, 1, 0)]
            .map(|(h, m, s)| morning.contains(at(h, m, s)));
        assert_eq!(held, [false, true, true, true, false]);
    }

    #[test]
    fn a_band_ending_before_it_starts_runs_through_midnight() {
        let night = band("2200-0200");
        let held =
            [(12, 0, 0), (21, 59, 0), (22, 0, 0), (23, 30, 0), (0, 0, 0), (2, 0, 0), (2, 1, 0)]
                .map(|(h, m, s)| night.contains(at(h, m, s)));
        assert_eq!(held, [false, false, true, true, true, true, false]);
    }

    #[test]
    fn a_band_starting_and_ending_together_is_one_minute() {
        let noon = band("1200-1200");
        let held =
            [(11, 59, 0), (12, 0, 30), (12, 1, 0)].map(|(h, m, s)| noon.contains(at(h, m, s)));
        assert_eq!(held, [false, true, false]);
    }

    #[test]
    fn a_band_admits_a_moment_by_its_time_in_utc() {
        let morning = band("0800-1000");
        let admitted = ["2026-10-09T07:59:00Z", "2026-10-09T09:00:00Z", "2026-10-09T10:01:00Z"]
            .map(|moment| morning.admits(moment.parse().unwrap()));
        assert_eq!(admitted, [false, true, false]);
    }

    #[test]
    fn ftp_default_passive_ports() {
        let (lo, hi) = FtpConfig::default_passive_ports();
        assert_eq!(lo, 49152);
        assert_eq!(hi, 65535);
    }

    #[test]
    fn storage_is_in_memory_only_when_it_says_so() {
        let mut storage = StorageConfig::default();
        assert!(!storage.in_memory());
        storage.sqlite_data_dir = ":memory:".into();
        assert!(storage.in_memory());
    }

    #[test]
    fn a_new_station_config_has_sensible_values() {
        let sc = Config::new(StationConfig::new(station::Id::parse("N7LEM").unwrap()));
        assert_eq!(sc.station.id.to_string(), "N7LEM");
        // A config that names no services stays honest: the binary
        // decides what "no services" means (ubbnode applies the
        // station defaults; the daemon requires the absence).
        assert!(sc.services.is_none());
        assert!(sc.telemetry.otlp_endpoint.is_none());
        assert_eq!(sc.storage.sqlite_data_dir, std::path::Path::new("./data"));
        assert!(sc.aprs().is_none());
        assert!(sc.mail().is_none());
    }

    #[test]
    fn the_node_answers_over_ax25_on_the_first_callsign_its_service_names() {
        use services::{Address, NodeService, Ports, ServicesConfig};
        let id = |text: &str| station::Id::parse(text).unwrap();
        let mut sc = Config::new(StationConfig::new(id("N7LEM")));
        assert_eq!(sc.node_ax25_callsign(), None);
        sc.services = Some(ServicesConfig {
            node: Some(NodeService {
                address: vec![
                    Address::Netrom {
                        alias: crate::types::netrom::Alias::parse("LEMHUB").unwrap(),
                        quality: crate::types::netrom::routing::Quality::new(200).unwrap(),
                    },
                    Address::Ax25 { id: id("N7LEM-3"), ports: Ports::Every },
                    Address::Ax25 { id: id("N7LEM-4"), ports: Ports::Every },
                ],
            }),
            ..ServicesConfig::default()
        });
        assert_eq!(sc.node_ax25_callsign(), Some(&id("N7LEM-3")));
    }
}

#[cfg(test)]
mod tests {
    use super::{Invocation, parse_kdl_ttylinkd_config};
    use crate::config::{services, tnc, ttylinkd};
    use crate::types::station;

    const TTYLINKD: &str = "daemon {\n    address unix \"/run/packetd/sessions.sock\"\n}\ntalk {\n    address ax25 \"KZ2X-4\"\n    operator {\n        address tcp \"127.0.0.1\" 9030\n        callsign \"KZ2X\"\n        callsign \"n7lem\"\n        identity \"/var/lib/ubbnode/identity.db\"\n    }\n}\n";

    #[test]
    fn a_ttylinkd_names_the_daemon_where_it_answers_and_where_an_operator_sits() {
        let config = parse_kdl_ttylinkd_config(TTYLINKD).unwrap();
        assert_eq!(config.daemon, tnc::Address::Unix("/run/packetd/sessions.sock".into()));
        assert_eq!(
            config.talk,
            ttylinkd::Talk {
                addresses: vec![services::Address::Ax25 {
                    id: station::Id::parse("KZ2X-4").unwrap(),
                    ports: services::Ports::Every,
                }],
                operator: ttylinkd::Operator {
                    address: "127.0.0.1:9030".parse().unwrap(),
                    callsigns: vec![
                        station::Callsign::new("KZ2X").unwrap(),
                        station::Callsign::new("N7LEM").unwrap(),
                    ],
                    identity: "/var/lib/ubbnode/identity.db".into(),
                },
                at_once: std::num::NonZeroUsize::MIN,
                busy: "The operator is busy.  Please leave mail.".into(),
                away: "Nobody is at the keyboard.  Please leave mail.".into(),
                offer: "*** call from".into(),
            }
        );
    }

    #[test]
    fn a_ttylinkd_advertises_an_alias_and_says_its_texts() {
        let text = TTYLINKD.replace(
            "    address ax25 \"KZ2X-4\"\n",
            "    address ax25 \"KZ2X-4\"\n    address netrom \"KZTALK\" quality=180\n    at_once 3\n    busy \"Try later.\"\n    away \"Out.\"\n",
        );
        let talk = parse_kdl_ttylinkd_config(&text).unwrap().talk;
        assert_eq!(
            talk.addresses[1],
            services::Address::Netrom {
                alias: crate::types::netrom::Alias::parse("KZTALK").unwrap(),
                quality: crate::types::netrom::routing::Quality::new(180).unwrap(),
            }
        );
        assert_eq!(talk.at_once.get(), 3);
        assert_eq!((talk.busy.as_str(), talk.away.as_str()), ("Try later.", "Out."));
    }

    #[test]
    fn a_ttylinkd_is_refused_what_it_cannot_answer_with() {
        let refused = |text: &str| parse_kdl_ttylinkd_config(text).unwrap_err().to_string();
        assert_eq!(
            refused(&TTYLINKD.replace("    address ax25 \"KZ2X-4\"\n", "")),
            "missing required parameter: talk.address"
        );
        assert_eq!(
            refused(
                &TTYLINKD
                    .replace("address ax25 \"KZ2X-4\"", "address netrom \"KZTALK\" quality=200")
            ),
            "invalid value for talk.address: 'netrom' (an alias advertises a station, so name an ax25 address too)"
        );
        assert_eq!(
            refused(
                &TTYLINKD.replace("        callsign \"KZ2X\"\n        callsign \"n7lem\"\n", "")
            ),
            "missing required parameter: talk.operator.callsign"
        );
        assert_eq!(
            refused(
                &TTYLINKD.replace("        callsign \"n7lem\"\n", "        callsign \"KZ2X-2\"\n")
            ),
            "invalid value for talk.operator.callsign: 'KZ2X-2' (invalid character in callsign: -)"
        );
        assert_eq!(
            refused(&TTYLINKD.replace("        identity \"/var/lib/ubbnode/identity.db\"\n", "")),
            "missing required parameter: talk.operator.identity"
        );
        assert_eq!(
            refused(&TTYLINKD.replace("talk {\n", "talk {\n    at_once 0\n")),
            "invalid value for talk.at_once: '0' (how many conversations at once, so at least one)"
        );
        assert_eq!(
            refused(&TTYLINKD.replace("talk {\n", "talk {\n    at-once 2\n")),
            "configuration does not match the schema:\n  line 5: unknown key \"at-once\" in talk (did you mean \"at_once\"?)"
        );
        assert_eq!(
            refused(&TTYLINKD.replace("address ax25 \"KZ2X-4\"", "address tcp \"0.0.0.0\" 9031")),
            "configuration does not match the schema:\n  line 5: unknown address kind \"tcp\" in talk; a talk address is ax25 or netrom"
        );
        assert_eq!(
            refused(
                &TTYLINKD
                    .replace("    operator {\n        address tcp \"127.0.0.1\" 9030\n        callsign \"KZ2X\"\n        callsign \"n7lem\"\n        identity \"/var/lib/ubbnode/identity.db\"\n    }\n", "")
            ),
            "missing required parameter: talk.operator"
        );
    }

    #[test]
    fn a_kdl_syntax_error_names_its_line() {
        let Err(err) =
            parse_kdl_station_config("station {\n    id \"N7LEM\"\n}\nservices {\n    bbs {\n")
        else {
            panic!("an unclosed block was accepted");
        };
        assert_eq!(err.to_string(), "line 5: KDL parse error: No closing '}' for child block");
    }

    #[test]
    fn an_invocation_is_a_command_and_a_path_in_either_order() {
        let parse = |a: &[&str]| {
            Invocation::parse(
                a.iter().map(ToString::to_string),
                "stationd.kdl",
                schema::Owner::Either,
            )
            .map(|i| (i.command, i.config_path))
            .map_err(|e| e.to_string())
        };
        assert_eq!(parse(&[]), Ok((Command::Run, "stationd.kdl".to_owned())));
        assert_eq!(parse(&["site.kdl"]), Ok((Command::Run, "site.kdl".to_owned())));
        assert_eq!(parse(&["--check", "site.kdl"]), Ok((Command::Check, "site.kdl".to_owned())));
        assert_eq!(parse(&["site.kdl", "--check"]), Ok((Command::Check, "site.kdl".to_owned())));
        assert_eq!(
            parse(&["--add-sysop", "n7lem"]),
            Ok((
                Command::AddSysop(station::Callsign::of("N7LEM").unwrap()),
                "stationd.kdl".to_owned()
            ))
        );
        assert_eq!(
            parse(&["--add-sysop"]),
            Err("missing argument for option '--add-sysop'".into())
        );
        assert_eq!(
            parse(&["--add-sysop", "1234567890"]),
            Err("1234567890 is no callsign: callsign base too long (max 6 characters): 1234567890"
                .into())
        );
        assert_eq!(parse(&["--verbose"]), Err("invalid option '--verbose'".into()));
        assert_eq!(parse(&["a.kdl", "b.kdl"]), Err("unexpected argument \"b.kdl\"".into()));
    }
    use super::*;

    /// Parse a hierarchical KDL config string into Config.
    #[test]
    fn parse_hierarchical_kdl_station_config() {
        let kdl = r#"
station {
    id "N7LEM"
    ctext "Welcome to N7LEM!\r\n"
    storage "./data/db"
}

telemetry {
    otlp_endpoint "http://localhost:4317"
    service_name "n7lem-node"
}
services {
    telnet {
        address tcp "*" 9000
    }
    http {
        address tcp "*" 9080
    }
    chat {
        welcome "Welcome to chat!"
    }
    bbs {
        personal_lifetime_days 60
        autofwd {
            enabled #true
            reselect_interval 7200
        }
    }
}
"#;

        let sc = parse_kdl_station_config(kdl).unwrap().into_config();

        // Identity
        assert_eq!(sc.station.id.to_string(), "N7LEM");

        // Services — per-service Option<Config>
        let svc = sc.services.as_ref().unwrap();
        assert_eq!(svc.telnet.as_ref().unwrap().tcp[0].addr.port(), 9000);
        assert_eq!(svc.http.as_ref().unwrap().tcp[0].addr.port(), 9080);
        assert_eq!(svc.bbs.as_ref().unwrap().lifetimes.personal, 60);

        // Beacons
        assert_eq!(sc.station.ctext.as_deref(), Some("Welcome to N7LEM!\r\n"));

        // Chat (now in services)
        let chat = svc.chat.as_ref().unwrap();
        assert_eq!(chat.welcome, "Welcome to chat!");

        // Telemetry
        assert_eq!(sc.telemetry.otlp_endpoint.as_deref(), Some("http://localhost:4317"));
        assert_eq!(sc.telemetry.service_name.as_deref(), Some("n7lem-node"));

        // Security

        // Storage
        assert_eq!(sc.storage.sqlite_data_dir, std::path::Path::new("./data/db"));

        // Mail with nested autofwd
        let mail = sc.mail().expect("mail section should be Some");
        assert_eq!(mail.lifetimes.personal, 60);
        assert!(mail.autofwd.enabled);
        assert_eq!(mail.autofwd.reselect_interval, std::time::Duration::from_secs(7200));
    }

    /// The explicit `tcp "<addr>" <port>` binding form yields the
    /// exact socket address, not just a port on a default address.
    #[test]
    fn parse_explicit_tcp_bindings() {
        let kdl = r#"
station {
    id "N0CALL-1"
    storage ":memory:"
}
services {
    telnet {
        address tcp "127.0.0.1" 18010
    }
    http {
        address tcp "127.0.0.1" 18080
    }
}
"#;
        let sc = parse_kdl_station_config(kdl).unwrap().into_config();
        let svc = sc.services.as_ref().expect("services should parse");
        assert_eq!(svc.telnet.as_ref().unwrap().tcp[0].addr, "127.0.0.1:18010".parse().unwrap());
        assert_eq!(svc.http.as_ref().unwrap().tcp[0].addr, "127.0.0.1:18080".parse().unwrap());
    }
}
