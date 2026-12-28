// SPDX-License-Identifier: ISC

//! The station configuration and its KDL parser.
//!
//! [`parse_kdl_station_config`] is the primary entry point.  It parses a
//! KDL string into a [`ParsedConfig`], which holds the root type,
//! [`Config`].
//!
//! The [`services`] submodule contains the address and service types.
//!
//! Design: [services-config](/docs/stationd/design/services-config.md)

pub mod destinations;
mod kdl_parse;
pub use kdl_parse::password_hash;
pub mod listener;
pub mod lsockemud;
pub mod packetd;
pub mod programs;
pub mod reference;
#[cfg(test)]
mod render;
pub mod schema;
pub mod services;
mod stanza;
#[cfg(any(test, feature = "test-util"))]
pub mod testing;
pub mod ttylink;

use std::num::NonZeroU16;
use std::path::PathBuf;
use std::time::Duration;

use kdl::KdlDocument;
use thiserror::Error;
pub(crate) use urf::geo::Position;
use urf::packet::identity;
use urf::port;
use urf::station;
use urf_mail::Gateway;
use urf_mail::charset::Charset;
use urf_mail::message;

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
    Schema(#[from] urf::kdl::schema::Mismatches),
    #[error(transparent)]
    NamedTwice(#[from] identity::NamedTwice),
    #[error("the lsockemud stanza: {0}")]
    Lsockemud(urf::kdl::Error),
}

impl From<identity::Refused> for ConfigError {
    fn from(refused: identity::Refused) -> Self {
        match refused {
            identity::Refused::Missing(key) => Self::Missing(key),
            identity::Refused::Invalid(invalid) => invalid.into(),
            identity::Refused::NamedTwice(twice) => twice.into(),
        }
    }
}

impl From<urf::kdl::Invalid> for ConfigError {
    fn from(invalid: urf::kdl::Invalid) -> Self {
        Self::InvalidValue { key: invalid.key, value: invalid.value, reason: invalid.reason }
    }
}

/// What a binary was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run,
    Check,
}

pub struct Invocation {
    pub command: Command,
    pub config_path: String,
    pub port_file: Option<camino::Utf8PathBuf>,
}

fn text(parser: &mut lexopt::Parser) -> Result<String, lexopt::Error> {
    use lexopt::ValueExt;
    parser.value()?.string()
}

impl Invocation {
    pub fn parse(
        args: impl IntoIterator<Item = String>,
        default_path: &str,
    ) -> Result<Self, lexopt::Error> {
        use lexopt::prelude::*;
        let mut parser = lexopt::Parser::from_args(args);
        let mut command = Command::Run;
        let mut config_path = None;
        let mut port_file = None;
        while let Some(arg) = parser.next()? {
            match arg {
                Long("check") => command = Command::Check,
                Long("port-file") => port_file = Some(text(&mut parser)?.into()),
                Value(path) if config_path.is_none() => config_path = Some(path.string()?),
                other => return Err(other.unexpected()),
            }
        }
        let config_path = config_path.unwrap_or_else(|| default_path.to_string());
        Ok(Self { command, config_path, port_file })
    }

    pub fn load(&self) -> anyhow::Result<Box<Config>> {
        load(std::path::Path::new(&self.config_path))
    }
}

pub fn load(path: &std::path::Path) -> anyhow::Result<Box<Config>> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("Failed to read config file '{}': {e}", path.display()))?;
    Ok(parse_kdl_station_config(&content)
        .map_err(|e| anyhow::anyhow!("Failed to parse config: {e}"))?
        .finalize(path))
}

pub fn parse_kdl_station_config(input: &str) -> Result<ParsedConfig, ConfigError> {
    let doc = document(input)?;
    // A file that does not match the schema is rejected before anything
    // is built from it.
    schema::validate(input, &doc)?;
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

/// A parsed but not yet finalized station configuration.
///
/// Produced by [`parse_kdl_station_config`].  Call [`finalize`](Self::finalize)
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
    #[cfg(any(test, feature = "test-util"))]
    pub fn into_config(self) -> Config {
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
    pub remote_email: Option<message::At>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpAccount {
    /// SMTP server hostname for outbound mail.
    pub host: String,
    /// SMTP server port (typically 25, 465, or 587).
    pub port: u16,
    pub security: Security,
    /// The account for AUTH LOGIN.  Without one, the server is not asked
    /// to authenticate.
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
    pub alias: Option<urf::netrom::Alias>,
}

/// Configuration for the relay port (Winlink/PAT gateway service).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConfig {
    pub tcp: services::Bindings,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forwarding {
    Fbb {
        /// Whether B1 (LZH) compression is allowed.
        allow_b1: bool,
        /// Whether B2 (binary compressed) protocol is allowed.
        allow_b2: bool,
        allow_didadit: bool,
    },
    Mbl {
        ctrl_z: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReverseForwarding {
    /// Reverse forwarding interval (`None` = same as fwd_interval).
    pub interval: Option<Duration>,
}

/// How a forwarding session reaches its partner.
///
/// A BBS on the same channel is reached over an AX.25 link, and one that
/// the network has a route to is reached over a NET/ROM circuit.  This is
/// configured beside the partner's callsign.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ForwardVia {
    /// A NET/ROM circuit, routed by packetd.  This is the default for a
    /// partner with no address of its own.
    #[default]
    Netrom,
    /// A connected-mode AX.25 link on a port, through any digipeaters
    /// listed.
    Ax25 {
        /// The port to call on.
        port: port::Name,
        /// Digipeaters to route through, in order.
        via: Vec<station::Id>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbtpPartner {
    pub password: urf_mail::abtp::Password,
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
        self.contains(now.to_zoned_datetime(jiff::tz::TimeZone::UTC).time())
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

/// A BBS a partner takes mail AT: either one BBS by name, or every BBS
/// whose name begins with a prefix (`VK*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtCall {
    Named(urf_mail::message::At),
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
            None => urf_mail::message::At::new(text)
                .map(Self::Named)
                .ok_or_else(|| NotAnAtCall(text.to_owned())),
        }
    }
}

impl std::fmt::Display for AtCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Named(at) => write!(f, "{}", at.as_bstr()),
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
    pub to_calls: Vec<urf_mail::message::Recipient>,
    /// BBSs to forward AT, by name or by prefix.
    pub at_calls: Vec<AtCall>,
    /// Hierarchical address patterns for bulletins.
    pub ha_patterns: Vec<String>,
    /// Hierarchical address patterns for personal messages.
    pub ha_patterns_personal: Vec<String>,
    /// Forwarding interval (`None` = never on the timer).
    pub fwd_interval: Option<Duration>,
    /// Whether this partner initiates reverse forwarding.
    pub reverse: Option<ReverseForwarding>,
    /// Maximum FBB block size.
    pub max_fbb_block_size: usize,
    pub forwarding: Forwarding,
    /// Only forward personal messages to this partner.
    pub personal_only: bool,
    /// Forward new messages immediately (don't wait for interval timer).
    pub send_new: bool,
    /// Connect timeout.
    pub con_timeout: Duration,
    /// Hierarchical address of this BBS partner (for routing decisions).
    pub hierarchical_address: Option<urf_mail::ha::Address>,
    /// Time windows in which forwarding occurs (empty = always forward).
    pub fwd_times: Vec<TimeBand>,
    /// Connect script lines.
    pub connect_script: Vec<String>,
}

impl ForwardRemoteConfig {
    pub fn new(id: station::Id) -> Self {
        Self {
            id,
            via: ForwardVia::default(),
            forwarding: Forwarding::Fbb { allow_b1: false, allow_b2: false, allow_didadit: false },
            abtp: None,
            enabled: true,
            to_calls: Vec::new(),
            at_calls: Vec::new(),
            ha_patterns: Vec::new(),
            ha_patterns_personal: Vec::new(),
            fwd_interval: Some(Duration::from_secs(3600)),
            reverse: None,
            max_fbb_block_size: DEFAULT_MAX_FBB_BLOCK_SIZE,
            personal_only: false,
            send_new: false,
            con_timeout: Duration::from_secs(120),
            hierarchical_address: None,
            fwd_times: Vec::new(),
            connect_script: Vec::new(),
        }
    }

    pub fn protocol(&self) -> String {
        match (&self.abtp, &self.forwarding) {
            (Some(abtp), _) => match &abtp.id {
                Some(call) => format!("ABTP at {call}"),
                None => "ABTP".to_string(),
            },
            (None, Forwarding::Fbb { .. }) => "FBB".to_string(),
            (None, Forwarding::Mbl { .. }) => "MBL".to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// Identity
// ---------------------------------------------------------------------------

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
    pub shutdown_grace: std::time::Duration,
}

pub const DEFAULT_SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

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
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
        }
    }
}

// ---------------------------------------------------------------------------
// packetd
// ---------------------------------------------------------------------------

/// Where packetd serves the session interface.
///
/// If this is configured, the station attaches to packetd, so it can
/// place calls over the air and callers can reach its services.  If not,
/// the station is unattached: local services still work, and radio calls
/// are refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TncConfig {
    pub control: Option<urf::dial::SocketPath>,
    /// The gRPC endpoint packetd listens on, `http://host:port`.
    pub address: urf::dial::Address,
    pub descriptors: Option<urf::dial::SocketPath>,
}

// ---------------------------------------------------------------------------
// Chat
// ---------------------------------------------------------------------------

/// Chat service configuration.
///
/// Presence in [`ServicesConfig`](services::ServicesConfig) means the chat
/// service is offered.  `None` = chat disabled.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatConfig {
    /// Where chat answers callers: its own AX.25 callsign, its NET/ROM
    /// alias, or both.  If empty, chat is reachable only by command from
    /// the node.
    pub address: Vec<services::Address>,
    /// Welcome message shown when a user joins chat.
    pub welcome: String,
    /// Inter-node chat links.
    pub links: Vec<ChatLinkConfig>,
}

impl ChatConfig {
    pub fn links_to(&self, station: &station::Id) -> bool {
        self.links.iter().any(|link| link.remote == *station)
    }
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
    /// Where callers reach the conference: its own AX.25 station ID, its
    /// NET/ROM alias, or both.  If empty, the conference is reachable only
    /// by command from the node.
    pub address: Vec<services::Address>,
    /// This host's name as sent on the wire.  `None` means the station's
    /// callsign.
    pub host: Option<chatd_client::convers::Name>,
    /// Channel names, and the channel number each one stands for.
    pub channels: std::collections::BTreeMap<String, u32>,
    /// The other conference hosts this one links to.
    pub links: Vec<station::Id>,
}

impl ConversConfig {
    pub fn links_to(&self, station: &station::Id) -> bool {
        self.links.contains(station)
    }
}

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
    pub sockets: Option<PathBuf>,
}

impl StorageConfig {
    /// Whether the station keeps its databases in memory, which
    /// `sqlite_data_dir ":memory:"` asks for.
    pub fn in_memory(&self) -> bool {
        self.sqlite_data_dir == std::path::Path::new(":memory:")
    }

    pub fn socket_dir(&self) -> PathBuf {
        self.sockets.clone().unwrap_or_else(|| self.data_dir.join("sockets"))
    }
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            config_file_path: None,
            data_dir: ".".into(),
            sqlite_data_dir: "./data".into(),
            sockets: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserdConfig {
    pub storage: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessagesdConfig {
    pub storage: Option<PathBuf>,
}

// ---------------------------------------------------------------------------
// APRS
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AprsConfig {
    pub address: urf::dial::Address,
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
}

impl Default for MaintConfig {
    fn default() -> Self {
        Self { interval: Duration::from_secs(24 * 3600) }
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
        let to = message::Recipient::new(to).ok_or(NotAnAddress)?;
        Ok(Self { to, at })
    }
}

impl std::fmt::Display for WpAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.at {
            Some(at) => write!(f, "{}@{}", self.to.as_bstr(), at.as_bstr()),
            None => write!(f, "{}", self.to.as_bstr()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WpConfig {
    /// Where the White Pages broadcast is sent.  If empty, it is not sent.
    pub broadcast_to: Vec<WpAddress>,
}

/// BBS and mail subsystem configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailConfig {
    pub srp: bool,
    /// The address of the station's talk service, where the `O` command
    /// reaches a person.  If it is absent, `O` says the station has none.
    pub operator: Option<station::Id>,
    /// Enable White Pages directory.
    pub wp: Option<WpConfig>,
    pub lifetimes: Lifetimes,
    pub maint: Option<MaintConfig>,
    pub beacon: Option<MailBeaconConfig>,
    /// This station's own hierarchical address, which determines what
    /// area a bulletin has reached.
    pub hierarchical_address: Option<urf_mail::ha::Address>,
    pub continents: urf_mail::ha::Continents,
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
    pub charset: Charset,
    /// Where ABTP forwarding partners are answered.
    pub abtp: Option<services::AbtpService>,
}

impl Default for MailConfig {
    fn default() -> Self {
        Self {
            srp: false,
            operator: None,
            wp: None,
            lifetimes: Lifetimes::default(),
            maint: None,
            beacon: None,
            hierarchical_address: None,
            continents: urf_mail::ha::Continents::TwoLetter,
            forward_personal_to_many: false,
            sys_messages_to_sysop: false,
            forward_remotes: Vec::new(),
            filters: MailFilterConfig::default(),
            autofwd: AutofwdConfig::default(),
            address: Vec::new(),
            listeners: Listeners::default(),
            charset: Charset::default(),
            abtp: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailPatterns {
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub at: Vec<String>,
    pub bid: Vec<String>,
}

/// Message rejection and hold filters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailFilterConfig {
    pub reject: MailPatterns,
    pub hold: MailPatterns,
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
}

/// HTTP server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpConfig {
    /// TCP bindings.
    pub tcp: services::Bindings,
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
    pub passive_ports: PortRange,
}

impl FtpConfig {
    /// Default passive port range for FTP data connections.
    pub(crate) fn default_passive_ports() -> PortRange {
        const FIRST: NonZeroU16 = NonZeroU16::new(49152).unwrap();
        PortRange { first: FIRST, last: NonZeroU16::MAX }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortRange {
    first: NonZeroU16,
    last: NonZeroU16,
}

impl PortRange {
    pub fn new(first: NonZeroU16, last: NonZeroU16) -> Option<Self> {
        (first <= last).then_some(Self { first, last })
    }

    pub fn first(self) -> NonZeroU16 {
        self.first
    }

    pub fn last(self) -> NonZeroU16 {
        self.last
    }
}

// ---------------------------------------------------------------------------
// Top-level station config
// ---------------------------------------------------------------------------

/// The station's configuration, parsed from KDL by this crate.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// The station: its callsigns, texts and locator.
    pub station: StationConfig,
    pub netrom: Option<identity::Netrom>,
    pub rose: Option<identity::Rose>,
    pub arngll: Option<urf::arngll::Address>,
    pub ports: Vec<urf::packet::identity::Port>,
    pub reserve: identity::Reserve,
    pub lsockemud: Option<lsockemud::Config>,
    pub tls: Option<Tls>,
    /// Where packetd is (`None` = unattached).
    pub tnc: Option<TncConfig>,
    /// All services offered by this station.
    ///
    /// `None` means the configuration named no services, and the station
    /// offers none.
    pub services: Option<services::ServicesConfig>,
    /// OpenTelemetry and logging.
    pub telemetry: urf::telemetry::TelemetryConfig,
    /// Storage paths.
    pub storage: StorageConfig,
    /// ISP gateway configuration.
    pub isp: Option<IspConfig>,
    pub ttylink: Option<ttylink::TtyLink>,
    pub userd: UserdConfig,
    pub messagesd: MessagesdConfig,
    pub programs: programs::Programs,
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
            reserve: identity::Reserve::default(),
            lsockemud: None,
            tls: None,
            tnc: None,
            services: None,
            telemetry: urf::telemetry::TelemetryConfig::default(),
            storage: StorageConfig::default(),
            isp: None,
            ttylink: None,
            userd: UserdConfig::default(),
            messagesd: MessagesdConfig::default(),
            programs: programs::Programs::default(),
        }
    }

    pub(crate) fn names_an_identity(&self) -> bool {
        self.netrom.is_some()
            || self.rose.is_some()
            || self.arngll.is_some()
            || !self.ports.is_empty()
    }

    fn interfaces(&self) -> impl Iterator<Item = &lsockemud::Interface> {
        self.lsockemud.iter().flat_map(|lsockemud| &lsockemud.interfaces)
    }

    pub fn held(&self) -> identity::Reserve {
        let mut held = self.reserve.clone();
        for interface in self.interfaces() {
            match interface.addressing {
                lsockemud::Addressing::Ax25 { .. } => {}
                lsockemud::Addressing::Netrom { id, .. } => {
                    held.netrom.insert(id);
                }
                lsockemud::Addressing::Rose { address } => {
                    held.rose.insert(address);
                }
            }
        }
        held
    }

    pub(crate) fn netrom_holder(&self, address: &station::Id) -> Option<String> {
        if self.reserve.netrom.contains(address) {
            return Some(identity::Reserve::PLACE.to_owned());
        }
        let at = lsockemud::Address::Netrom(*address);
        self.interfaces()
            .find(|interface| interface.addressing.address() == at)
            .map(lsockemud::Interface::holder)
    }

    fn lsockemud_beside_the_node(&self) -> Result<(), identity::Refused> {
        if !self.names_an_identity() {
            return Ok(());
        }
        for interface in self.interfaces() {
            let holder = interface.holder();
            match interface.addressing {
                lsockemud::Addressing::Ax25 { .. } => {}
                lsockemud::Addressing::Netrom { id, .. } => {
                    identity::netrom_beside(id, &holder, self.netrom.as_ref())?;
                    self.reserve.netrom_free(id, &holder)?;
                }
                lsockemud::Addressing::Rose { address } => {
                    identity::rose_beside(address, &holder, self.rose.as_ref())?;
                    self.reserve.rose_free(address, &holder)?;
                }
            }
        }
        Ok(())
    }

    /// The BBS, when the station runs one.
    pub fn mail(&self) -> Option<&MailConfig> {
        self.services.as_ref()?.bbs.as_ref()
    }

    pub fn internet_gateway(&self) -> Option<Gateway> {
        self.isp.as_ref().map(|isp| Gateway { bbs: isp.remote_email.clone() })
    }

    pub fn mail_charset(&self) -> Charset {
        self.mail().map(|mail| mail.charset.clone()).unwrap_or_default()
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

    pub fn heard(&self) -> Option<&services::HeardConfig> {
        self.services.as_ref()?.heard.as_ref()
    }

    /// The node's NET/ROM alias, when it has one.
    pub fn node_alias(&self) -> Option<&urf::netrom::Alias> {
        self.netrom.as_ref()?.alias.as_ref()
    }

    /// The callsign the node answers on over AX.25, which is also the
    /// source of a call it places for a caller.
    pub fn node_ax25_address(&self) -> Option<&station::Id> {
        self.services.as_ref()?.node.as_ref()?.ax25_address()
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    #[test]
    fn mail_config_defaults() {
        let mail = MailConfig::default();
        assert_eq!(mail.lifetimes.personal, 30);
        assert_eq!(mail.lifetimes.bulletin, 30);
        assert_eq!(mail.lifetimes.traffic, 30);
        assert_eq!(mail.lifetimes.bid, 60);
        assert_eq!(mail.maint, None, "no maint stanza, so no maintenance");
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
        let ports = FtpConfig::default_passive_ports();
        assert_eq!(ports.first().get(), 49152);
        assert_eq!(ports.last().get(), 65535);
    }

    #[test]
    fn storage_is_in_memory_only_when_it_says_so() {
        let mut storage = testing::config().storage;
        assert!(storage.in_memory());
        storage.dir = "/var/lib/urf".into();
        assert!(!storage.in_memory());
    }

    #[test]
    fn a_new_station_config_has_sensible_values() {
        let sc = Config::new(StationConfig::new("N7LEM".parse::<station::Id>().unwrap()));
        assert_eq!(sc.station.id.to_string(), "N7LEM");
        // A config that names no services parses as `None`, not as the
        // station defaults.
        assert!(sc.services.is_none());
        assert!(sc.telemetry.otlp_endpoint.is_none());
        assert_eq!(sc.storage.dir, std::path::Path::new("./data"));
        assert!(sc.aprs().is_none());
        assert!(sc.mail().is_none());
    }

    #[test]
    fn a_station_says_how_many_heard_stations_to_keep_or_says_nothing() {
        let keep = |kdl: &str| {
            let config = parse_kdl_station_config(kdl).unwrap().into_config();
            config.heard().map(|heard| heard.keep)
        };
        assert_eq!(
            keep("station { id \"N7LEM\"; sockets \"/run/urf\" }\nservices { heard { keep 3 } }\n"),
            Some(3)
        );
        assert_eq!(keep("station { id \"N7LEM\"; sockets \"/run/urf\" }\n"), None);
    }

    #[test]
    fn the_node_answers_over_ax25_on_the_first_address_its_service_names() {
        use services::{Address, NodeService, ServicesConfig};
        use urf::port::Ports;
        let id = |text: &str| text.parse::<station::Id>().unwrap();
        let mut sc = Config::new(StationConfig::new(id("N7LEM")));
        assert_eq!(sc.node_ax25_address(), None);
        sc.services = Some(ServicesConfig {
            node: Some(
                NodeService::new(vec![
                    Address::Tcp(services::TcpBinding {
                        addr: "127.0.0.1:8023".parse().unwrap(),
                        tls: None,
                    }),
                    Address::Ax25 { id: id("N7LEM-3"), ports: Ports::Every },
                    Address::Ax25 { id: id("N7LEM-4"), ports: Ports::Every },
                ])
                .unwrap(),
            ),
            ..ServicesConfig::default()
        });
        assert_eq!(sc.node_ax25_address(), Some(&id("N7LEM-3")));
    }
}

#[cfg(test)]
mod tests {
    use super::{Invocation, parse_kdl_station_config};
    use crate::{services, ttylink};
    use urf::station;

    const TTYLINK: &str = "station {\n    id \"KZ2X\"\n    sockets \"/run/urf\"\n}\nttylink {\n    address ax25 \"KZ2X-4\"\n    operator {\n        address tcp \"127.0.0.1\" 9030\n        callsign \"kz2x\"\n        slots 2\n    }\n}\n";

    fn ttylink(text: &str) -> Result<Option<ttylink::TtyLink>, String> {
        parse_kdl_station_config(text)
            .map(|parsed| parsed.into_config().ttylink)
            .map_err(|e| e.to_string())
    }

    #[test]
    fn each_fuzz_seed_is_a_configuration_the_station_accepts() {
        for seed in [
            include_str!("../fuzz/corpus/config/stationd.kdl"),
            include_str!("../fuzz/corpus/config/ubbnode.kdl"),
        ] {
            let config = parse_kdl_station_config(seed).map(super::ParsedConfig::into_config);
            assert_eq!(
                config.map(|config| config.station.id).map_err(|e| e.to_string()),
                Ok("KZ2X".parse::<station::Id>().unwrap())
            );
        }
    }

    #[test]
    fn a_ttylink_port_names_where_callers_reach_it_and_where_the_operator_logs_in() {
        assert_eq!(
            ttylink(TTYLINK).unwrap(),
            Some(ttylink::TtyLink {
                addresses: vec![services::Address::Ax25 {
                    id: "KZ2X-4".parse::<station::Id>().unwrap(),
                    ports: urf::port::Ports::Every,
                }],
                operator: ttylink::Operator {
                    address: "127.0.0.1:9030".parse().unwrap(),
                    callsign: "KZ2X".parse::<station::Callsign>().unwrap(),
                    slots: std::num::NonZeroUsize::new(2).unwrap(),
                    busy: None,
                    away: None,
                },
            })
        );
        assert_eq!(
            ttylink("station {\n    id \"KZ2X\"\n    sockets \"/run/urf\"\n}\n").unwrap(),
            None
        );
    }

    #[test]
    fn a_ttylink_port_answers_at_an_alias_and_on_tcp_and_says_its_own_texts() {
        let text = TTYLINK.replace(
            "    address ax25 \"KZ2X-4\"\n",
            "    address ax25 \"KZ2X-4\"\n    address netrom \"KZTALK\" quality=200\n    address tcp \"127.0.0.1\" 8787\n",
        ).replace("        slots 2\n", "        slots 2\n        busy \"Try later.\"\n        away \"Out.\"\n");
        let port = ttylink(&text).unwrap().unwrap();
        assert_eq!(
            port.addresses[1],
            services::Address::Netrom {
                alias: urf::netrom::Alias::parse("KZTALK").unwrap(),
                quality: urf::netrom::routing::Quality::new(200).unwrap(),
            }
        );
        assert!(matches!(port.addresses[2], services::Address::Tcp(_)));
        assert_eq!(port.operator.busy("KZ2X"), "Try later.");
        assert_eq!(port.operator.away("KZ2X"), "Out.");
    }

    #[test]
    fn a_ttylink_port_is_refused_what_it_cannot_answer_with() {
        let refused = |text: &str| ttylink(text).unwrap_err();
        assert_eq!(
            refused(&TTYLINK.replace("    address ax25 \"KZ2X-4\"\n", "")),
            "missing required parameter: ttylink.address"
        );
        assert_eq!(
            refused(
                &TTYLINK
                    .replace("address ax25 \"KZ2X-4\"", "address netrom \"KZTALK\" quality=200")
            ),
            "invalid value for ttylink.address: 'netrom' (an alias advertises a station, so name an ax25 address too)"
        );
        assert_eq!(
            refused(&TTYLINK.replace("        slots 2\n", "")),
            "missing required parameter: ttylink.operator.slots"
        );
        assert_eq!(
            refused(&TTYLINK.replace("        slots 2\n", "        slots 0\n")),
            "invalid value for ttylink.operator.slots: '0' (how many calls at once, so at least one)"
        );
        assert_eq!(
            refused(&TTYLINK.replace("        callsign \"kz2x\"\n", "")),
            "missing required parameter: ttylink.operator.callsign"
        );
        assert_eq!(
            refused(&TTYLINK.replace("callsign \"kz2x\"", "callsign \"KZ2X-2\"")),
            "invalid value for ttylink.operator.callsign: 'KZ2X-2' (invalid character in callsign: -)"
        );
        assert_eq!(
            refused(&TTYLINK.replace("        address tcp \"127.0.0.1\" 9030\n", "")),
            "missing required parameter: ttylink.operator.address"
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
    fn an_invocation_names_a_port_file_or_none() {
        let port_file = |a: &[&str]| {
            Invocation::parse(a.iter().map(ToString::to_string), "station.kdl").unwrap().port_file
        };
        assert_eq!(port_file(&["site.kdl"]), None);
        assert_eq!(port_file(&["--port-file", "/run/a.ports"]), Some("/run/a.ports".into()));
    }

    #[test]
    fn an_invocation_is_a_command_and_a_path_in_either_order() {
        let parse = |a: &[&str]| {
            Invocation::parse(a.iter().map(ToString::to_string), "station.kdl")
                .map(|i| (i.command, i.config_path))
                .map_err(|e| e.to_string())
        };
        assert_eq!(parse(&[]), Ok((Command::Run, "station.kdl".to_owned())));
        assert_eq!(parse(&["site.kdl"]), Ok((Command::Run, "site.kdl".to_owned())));
        assert_eq!(parse(&["--check", "site.kdl"]), Ok((Command::Check, "site.kdl".to_owned())));
        assert_eq!(parse(&["site.kdl", "--check"]), Ok((Command::Check, "site.kdl".to_owned())));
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
    sockets "/run/urf"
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

        // Chat
        let chat = svc.chat.as_ref().unwrap();
        assert_eq!(chat.welcome, "Welcome to chat!");

        // Telemetry
        assert_eq!(sc.telemetry.otlp_endpoint.as_deref(), Some("http://localhost:4317"));
        assert_eq!(sc.telemetry.service_name.as_deref(), Some("n7lem-node"));

        // Storage
        assert_eq!(sc.storage.dir, std::path::Path::new("./data/db"));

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
    sockets "/run/urf"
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
