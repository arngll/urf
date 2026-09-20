//! KDL configuration parsing.
//!
//! Parse, don't validate: callsigns become `Callsign`, hamaddrs become
//! `HamAddr`, port names are validated, modulation/framing strings map
//! to enums.

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;
use std::time::Duration;

use protocol::Callsign;
use protocol::hamaddr::HamAddr;
use protocol::netrom::routing::{Alias, Quality};
use protocol::netrom::transport::Window;
use protocol::rose::address::RoseAddress;
use protocol::rose::neighbour::MaxCalls;
use protocol::rose::route::Mask;
use protocol::station;

use crate::port;

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Error returned when configuration cannot be parsed.
#[derive(Debug)]
pub(crate) enum ConfigError {
    /// The KDL text could not be parsed.
    Kdl(kdl::KdlError),
    /// A required node is missing from the document.
    MissingNode(&'static str),
    /// A required field is missing from a node.
    MissingField { node: String, field: &'static str },
    /// A field's value has the wrong type (expected a string, got integer, etc.).
    WrongType {
        node: String,
        field: &'static str,
        expected: &'static str,
    },
    /// A string field value is not valid for the domain type.
    InvalidValue {
        node: String,
        field: &'static str,
        value: String,
        reason: String,
    },
    /// An integer field value is out of range.
    OutOfRange {
        node: String,
        field: &'static str,
        value: i128,
        range: &'static str,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Kdl(e) => write!(f, "KDL parse error: {e}"),
            Self::MissingNode(name) => write!(f, "missing required node: {name}"),
            Self::MissingField { node, field } => {
                write!(f, "missing required field '{field}' in node '{node}'")
            }
            Self::WrongType {
                node,
                field,
                expected,
            } => {
                write!(f, "field '{field}' in node '{node}' must be {expected}")
            }
            Self::InvalidValue {
                node,
                field,
                value,
                reason,
            } => {
                write!(
                    f,
                    "invalid value \"{value}\" for '{field}' in node '{node}': {reason}"
                )
            }
            Self::OutOfRange {
                node,
                field,
                value,
                range,
            } => {
                write!(
                    f,
                    "value {value} for '{field}' in node '{node}' out of range ({range})"
                )
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Kdl(e) => Some(e),
            _ => None,
        }
    }
}

impl From<kdl::KdlError> for ConfigError {
    fn from(e: kdl::KdlError) -> Self {
        Self::Kdl(e)
    }
}

// ---------------------------------------------------------------------------
// Modulation
// ---------------------------------------------------------------------------

/// RF modulation type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Modulation {
    Afsk1200,
    G3ruh9600,
    Qpsk,
    Oqpsk,
}

impl std::str::FromStr for Modulation {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "AFSK1200" => Ok(Self::Afsk1200),
            "G3RUH9600" => Ok(Self::G3ruh9600),
            "QPSK" => Ok(Self::Qpsk),
            "OQPSK" => Ok(Self::Oqpsk),
            _ => Err(()),
        }
    }
}

/// 1200 baud, as a rate rather than a number that might be zero.
const BAUD_1200: NonZeroU32 = NonZeroU32::new(1200).unwrap();

/// 9600 baud, likewise.
const BAUD_9600: NonZeroU32 = NonZeroU32::new(9600).unwrap();

impl Modulation {
    /// Physical baud rate for this modulation type.
    ///
    /// Never zero, and the type says so: the adaptive T1 estimator
    /// divides by this rate to derive the physical floor on a frame's
    /// transit time, and a rate of zero would be a modulation that
    /// never sends anything.
    pub(crate) const fn baud_rate(self) -> NonZeroU32 {
        match self {
            Self::Afsk1200 => BAUD_1200,
            Self::G3ruh9600 => BAUD_9600,
            Self::Qpsk => BAUD_9600,
            Self::Oqpsk => BAUD_9600,
        }
    }
}

impl fmt::Display for Modulation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Afsk1200 => "AFSK1200",
            Self::G3ruh9600 => "G3RUH9600",
            Self::Qpsk => "QPSK",
            Self::Oqpsk => "OQPSK",
        })
    }
}

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

/// Link-layer framing type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Framing {
    Hdlc,
    Fx25,
    Il2p,
    Ieee802154,
}

impl std::str::FromStr for Framing {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "HDLC" => Ok(Self::Hdlc),
            "FX25" | "FX.25" => Ok(Self::Fx25),
            "IL2P" => Ok(Self::Il2p),
            "IEEE802154" | "IEEE802.15.4" => Ok(Self::Ieee802154),
            _ => Err(()),
        }
    }
}

impl fmt::Display for Framing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Hdlc => "HDLC",
            Self::Fx25 => "FX25",
            Self::Il2p => "IL2P",
            Self::Ieee802154 => "IEEE802154",
        })
    }
}

// ---------------------------------------------------------------------------
// Ax25Params
// ---------------------------------------------------------------------------

/// AX.25 v2.0 link-layer parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ax25Params {
    /// T1: outstanding I-frame or P-bit timeout.
    pub(crate) t1: Duration,
    /// T2: response delay timer.
    pub(crate) t2: Duration,
    /// T3: inactive link timer.
    pub(crate) t3: Duration,
    /// N2: maximum retransmission count.
    pub(crate) n2: u8,
    /// How many times an unanswered XID command goes again before the
    /// station is taken for v2.0 and the connection made with SABM.
    /// Section 6.3.2 gives the negotiation no retry count of its own;
    /// this is what a station that answers none costs.  Default 1.
    pub(crate) xid_retries: u8,
    /// Maximum frame information-field size in octets.
    pub(crate) max_frame_size: u16,
    /// Maximum outstanding I-frames (k).
    pub(crate) window_size: u8,
    /// Kill timer: disconnect links idle this long with no user data (seconds).
    /// 0 = disabled.
    pub(crate) kill_timeout_secs: u16,
    /// How long the port's medium may hold a copy of a frame, when it
    /// may duplicate or reorder them, as an IP path or a ring of
    /// digipeaters can; none on a medium that does neither.  Links on
    /// the port keep their sequence numbers clear of copies that old
    /// (ukza-ekp).
    pub(crate) frame_lifetime: Option<Duration>,
    /// Whether the port is a DAMA slave: a master coordinates the
    /// channel, and a link sends only in the turn a poll gives it
    /// (ukza-aqi.23).  Default false.
    pub(crate) dama_slave: bool,
}

impl Default for Ax25Params {
    fn default() -> Self {
        Self {
            t1: Duration::from_millis(3000),
            t2: Duration::from_millis(1000),
            t3: Duration::from_secs(30),
            n2: 10,
            xid_retries: 1,
            max_frame_size: 256,
            window_size: 7,
            kill_timeout_secs: 600,
            frame_lifetime: None,
            dama_slave: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Config structs
// ---------------------------------------------------------------------------

/// Node identity configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeConfig {
    pub(crate) callsign: Callsign,
    pub(crate) hamaddr: HamAddr,
    /// The name this node is known by on the air, as LinBPQ's
    /// NODEALIAS is.  Blank when it names none, in which case only an
    /// application that advertises one gives the node a name.
    pub(crate) alias: Alias,
    /// Enable OpenTelemetry metrics export.  Default false.
    pub(crate) telemetry: bool,
    /// Maximum number of concurrent AX.25 links.  Default 1024.
    pub(crate) max_links: usize,
}

/// Where a modem is: a URL to dial over TCP, or a Unix domain socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModemAddress {
    Tcp(tonic::transport::Uri),
    Unix(std::path::PathBuf),
}

impl ModemAddress {
    /// `address url "http://host:port"`: a modem reached over TCP.
    fn url(text: &str) -> Result<Self, String> {
        let uri = text
            .parse::<tonic::transport::Uri>()
            .map_err(|e| e.to_string())?;
        match uri.scheme_str() {
            Some("http" | "https") => Ok(Self::Tcp(uri)),
            _ => Err("expected http://host:port or https://host:port".into()),
        }
    }
}

impl fmt::Display for ModemAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp(uri) => uri.fmt(f),
            Self::Unix(path) => write!(f, "unix:{}", path.display()),
        }
    }
}

/// A modem: a service speaking `modem.proto` at an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModemConfig {
    pub(crate) name: String,
    pub(crate) address: ModemAddress,
}

/// What a port's frames go over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Medium {
    /// A radio: the modulations and framings its modem does, and the
    /// ones new connections use.
    Radio {
        modulations: Vec<Modulation>,
        framings: Vec<Framing>,
        default_modulation: Modulation,
        default_framing: Framing,
    },
    /// A wire, such as an IP path, at a rate in bits per second:
    /// nothing on it is modulated or framed (ukza-mho.4).
    Wire { rate: NonZeroU32 },
}

impl Medium {
    /// The rate frames cross the medium at, in bits per second, which
    /// is what the T1 floor is reckoned from.
    pub(crate) fn rate(&self) -> NonZeroU32 {
        match self {
            Self::Radio {
                default_modulation, ..
            } => default_modulation.baud_rate(),
            Self::Wire { rate } => *rate,
        }
    }
}

/// Per-port configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortConfig {
    pub(crate) name: String,
    /// The operator's number for the port: what the switch routes by,
    /// what `Ports` reports, and what the session daemon's operator
    /// types.  Unique among the ports.
    pub(crate) number: port::Id,
    /// The modem the port is on, by its name in the `modem` table.
    pub(crate) modem: String,
    /// The channel of that modem.
    pub(crate) channel: String,
    pub(crate) callsign: Option<station::Id>,
    /// The port's own HAM-64 address; the node's when unset.
    pub(crate) hamaddr: Option<HamAddr>,
    /// What the port's frames go over.
    pub(crate) medium: Medium,
    pub(crate) ax25: Ax25Params,
    pub(crate) digipeat_aliases: Vec<station::Id>,
    /// The port a frame this port digipeats leaves by, when that is
    /// not this one: BPQ's cross-port digipeating, where a station
    /// repeats between two radios rather than back out the one it
    /// heard.  Unset means the frame goes out the way it came, or by
    /// the port that answers to the callsign it was addressed
    /// through, if that is another.
    pub(crate) digipeat_to: Option<port::Id>,
    /// How the port does NET/ROM.
    pub(crate) netrom: PortNetrom,
    /// How the port acknowledges ARNGLL.
    pub(crate) arngll: PortArngll,
}

/// A port's ARNGLL policy: the `arngll` block in a port block.  A
/// unicast Data frame sent on the port asks for a MAC-level
/// acknowledgment, and is sent again while none comes; the port
/// beacons when told how often, and answers beacon requests always.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortArngll {
    /// How long an acknowledgment is waited for.  Default 3000 ms.
    pub(crate) ack_timeout: Duration,
    /// How many times a frame goes again unacknowledged.  Default 3.
    pub(crate) retries: u8,
    /// How often a beacon goes out; none when unset.
    pub(crate) beacon_interval: Option<Duration>,
    /// The network protocol number the beacons say.  Default 1,
    /// multi-protocol.
    pub(crate) protocol: u32,
    /// The network's name in the beacons, at most 16 bytes.
    pub(crate) network_name: Option<String>,
    /// The network id in the beacons.
    pub(crate) netid: Option<u16>,
    /// How the port's frames are secured, when they are (ukza-3fe).
    pub(crate) security: Option<ArngllSecurity>,
}

impl Default for PortArngll {
    fn default() -> Self {
        Self {
            ack_timeout: Duration::from_millis(3000),
            retries: 3,
            beacon_interval: None,
            protocol: 1,
            network_name: None,
            netid: None,
            security: None,
        }
    }
}

/// A port's ARNGLL security: the `security` block in its `arngll` block
/// (ukza-3fe, docs/design/arngll-security.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArngllSecurity {
    /// How long the MIC on a frame sent is.  Default 8 octets.
    pub(crate) mic: protocol::arngll::MicLen,
    /// Where the port's frame counter is reserved ahead.
    pub(crate) counter_file: std::path::PathBuf,
    /// The key shared with each peer, by the peer's address.
    pub(crate) pair_keys: std::collections::HashMap<HamAddr, protocol::arngll::security::Key>,
    /// Keys named by index.
    pub(crate) index_keys: BTreeMap<u8, protocol::arngll::security::Key>,
    /// The index key a frame to a station with no pair key is sealed
    /// with, and its index; such a frame is not sent when unset.
    pub(crate) send_key: Option<(u8, protocol::arngll::security::Key)>,
}

#[cfg(test)]
impl ArngllSecurity {
    /// Security with its counter in `counter_file`, an 8-octet MIC and
    /// no keys (for tests).
    pub(crate) fn keyless(counter_file: std::path::PathBuf) -> Self {
        Self {
            mic: protocol::arngll::MicLen::Octets8,
            counter_file,
            pair_keys: std::collections::HashMap::new(),
            index_keys: BTreeMap::new(),
            send_key: None,
        }
    }

    /// The same, with MICs of `mic` octets (for tests).
    pub(crate) fn with_mic(mut self, mic: protocol::arngll::MicLen) -> Self {
        self.mic = mic;
        self
    }

    /// The same, sharing `key` with `peer` (for tests).
    pub(crate) fn sharing(mut self, peer: &str, key: protocol::arngll::security::Key) -> Self {
        self.pair_keys
            .insert(HamAddr::try_from_callsign(peer).unwrap(), key);
        self
    }

    /// The same, holding `key` as index `index` (for tests).
    pub(crate) fn indexing(mut self, index: u8, key: protocol::arngll::security::Key) -> Self {
        self.index_keys.insert(index, key);
        self
    }

    /// The same, holding `key` as index `index` and sealing with it
    /// what has no pair key (for tests).
    pub(crate) fn sending_by(self, index: u8, key: protocol::arngll::security::Key) -> Self {
        let mut security = self.indexing(index, key.clone());
        security.send_key = Some((index, key));
        security
    }
}

/// A port's NET/ROM policy: the `netrom` block in a port block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortNetrom {
    /// Whether NODES broadcasts go out on this port and neighbours are
    /// learned on it.  Default true where the node does NET/ROM.
    pub(crate) enabled: bool,
    /// What a neighbour first heard on this port is worth; the node's
    /// `quality` when unset.
    pub(crate) quality: Option<Quality>,
    /// Whether routes heard on this port are rescaled by what the far
    /// end thinks of its link to us.  Default false.
    pub(crate) normalize: bool,
}

impl Default for PortNetrom {
    fn default() -> Self {
        Self {
            enabled: true,
            quality: None,
            normalize: false,
        }
    }
}

/// A configured neighbour: `route "CALL" port=N quality=Q` in the
/// `netrom` block.  Locked: never aged out, derated, or replaced.
/// With `inp3=#true`, an INP3 neighbour: its link is placed at start
/// and measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StaticRoute {
    pub(crate) neighbor: station::Id,
    pub(crate) port: port::Id,
    pub(crate) quality: Quality,
    pub(crate) inp3: bool,
}

/// How the node does INP3: the `inp3` block in the `netrom` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Inp3Config {
    /// Routes over this many hops are not taken.  Default 4.
    pub(crate) max_hops: u8,
    /// Routes slower than this are not taken.  Default 90 s.
    pub(crate) max_rtt: Duration,
    /// Between RTT measurements of a neighbour.  Default 240 s.
    pub(crate) rtt_interval: Duration,
    /// How long a reflection is waited for.  Default 60 s.
    pub(crate) rtt_timeout: Duration,
    /// Unanswered measurements before a neighbour is lost.  Default 2.
    pub(crate) rtt_retries: u8,
    /// Between tellings of routes that got worse.  Default 10 s.
    pub(crate) negative_delay: Duration,
    /// Between tellings of routes that got better.  Default 300 s.
    pub(crate) positive_delay: Duration,
    /// Between tellings of everything.  Default 3600 s.
    pub(crate) rif_interval: Duration,
}

impl Default for Inp3Config {
    fn default() -> Self {
        Self {
            max_hops: 4,
            max_rtt: Duration::from_secs(90),
            rtt_interval: Duration::from_secs(240),
            rtt_timeout: Duration::from_secs(60),
            rtt_retries: 2,
            negative_delay: Duration::from_secs(10),
            positive_delay: Duration::from_secs(300),
            rif_interval: Duration::from_secs(3600),
        }
    }
}

/// NET/ROM layer-3 parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NetromConfig {
    /// The station ID this node's circuits and broadcasts name, and
    /// that a circuit to it is dialled at; the node's callsign when
    /// unset, as ROSE has it.  A far end decides what an arriving
    /// AX.25 link is for by the callsign that sent it -- LinBPQ takes
    /// a link from a station it knows as a node to be an inter-node
    /// link and expects NET/ROM on it -- so a node that is also to be
    /// reachable as a plain station wants the two kept apart.
    pub(crate) callsign: Option<station::Id>,
    /// What a neighbour first heard is worth, on a port that does not
    /// say otherwise.
    pub(crate) quality: Quality,
    /// NODES broadcast interval (config value is in seconds, not ms like AX.25 timers).
    pub(crate) broadcast_interval: Duration,
    pub(crate) ttl: u8,
    pub(crate) min_quality: u8,
    pub(crate) max_destinations: u16,
    pub(crate) obsolescence_init: u8,
    /// The window proposed for a circuit, and the most accepted.
    pub(crate) window: Window,
    /// The most information in one circuit frame.  Default 236.
    pub(crate) paclen: u16,
    /// T1 expiries before a circuit is given up.  Default 5.
    pub(crate) n2: u8,
    /// How long a circuit's acknowledgment waits for a frame to ride
    /// on.  Default 1000 ms.
    pub(crate) ack_delay: Duration,
    /// Configured neighbours.
    pub(crate) routes: Vec<StaticRoute>,
    /// INP3, where the node does it.
    pub(crate) inp3: Option<Inp3Config>,
}

/// How the node does ROSE: the `rose` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoseConfig {
    /// This node's X.121 address.
    pub(crate) address: RoseAddress,
    /// The static routes, in the order given.
    pub(crate) routes: Vec<RoseRoute>,
    /// The call's timers and window.
    pub(crate) params: protocol::rose::state::Params,
    /// How many calls a neighbour link holds at once.
    pub(crate) max_calls: MaxCalls,
}

/// A static ROSE route: addresses whose first `mask` digits are the
/// prefix's are reached through `neighbour` on `port`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoseRoute {
    pub(crate) prefix: RoseAddress,
    pub(crate) mask: Mask,
    pub(crate) neighbour: station::Id,
    pub(crate) port: port::Id,
}

impl RoseConfig {
    /// The route table the routes make, longest mask first.
    pub(crate) fn routes(
        &self,
    ) -> protocol::rose::route::Routes<protocol::netrom::routing::Via<port::Id>> {
        let mut routes = protocol::rose::route::Routes::default();
        for route in &self.routes {
            routes.add(
                route.prefix,
                route.mask,
                protocol::netrom::routing::Via {
                    id: route.neighbour,
                    port: route.port,
                },
            );
        }
        routes
    }
}

/// Bridge configuration — pairs of port names to link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BridgeConfig {
    pub(crate) links: Vec<(String, String)>,
}

/// Top-level daemon configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) node: NodeConfig,
    /// Where the session interface is served.
    pub(crate) sessions: crate::listen::Listen,
    pub(crate) modems: BTreeMap<String, ModemConfig>,
    pub(crate) ports: BTreeMap<String, PortConfig>,
    pub(crate) netrom: Option<NetromConfig>,
    pub(crate) rose: Option<RoseConfig>,
    pub(crate) bridge: Option<BridgeConfig>,
    /// Per-peer AX.25 version overrides.
    pub(crate) peers: BTreeMap<station::Id, protocol::ax25::Version>,
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

/// Get a required child node from a document.
fn require_node<'a>(
    doc: &'a kdl::KdlDocument,
    name: &'static str,
) -> Result<&'a kdl::KdlNode, ConfigError> {
    doc.get(name).ok_or(ConfigError::MissingNode(name))
}

/// Get a required string argument (first positional) from a child node of `doc`.
fn require_str_arg<'a>(
    doc: &'a kdl::KdlDocument,
    parent: &str,
    field: &'static str,
) -> Result<&'a str, ConfigError> {
    let node = doc.get(field).ok_or_else(|| ConfigError::MissingField {
        node: parent.to_owned(),
        field,
    })?;
    node.get(0)
        .and_then(|v| v.as_string())
        .ok_or_else(|| ConfigError::WrongType {
            node: parent.to_owned(),
            field,
            expected: "a string",
        })
}

/// Get an optional string argument from a child node of `doc`.
fn opt_str_arg<'a>(doc: &'a kdl::KdlDocument, field: &str) -> Option<&'a str> {
    doc.get(field)
        .and_then(|n| n.get(0))
        .and_then(|v| v.as_string())
}

/// Get a required integer from a child node of `doc`, bounded by a range.
fn require_int(
    doc: &kdl::KdlDocument,
    parent: &str,
    field: &'static str,
) -> Result<i128, ConfigError> {
    let node = doc.get(field).ok_or_else(|| ConfigError::MissingField {
        node: parent.to_owned(),
        field,
    })?;
    node.get(0)
        .and_then(|v| v.as_integer())
        .ok_or_else(|| ConfigError::WrongType {
            node: parent.to_owned(),
            field,
            expected: "an integer",
        })
}

/// Get an optional integer from a child node of `doc`.
fn opt_int(doc: &kdl::KdlDocument, field: &str) -> Option<i128> {
    doc.get(field)
        .and_then(|n| n.get(0))
        .and_then(|v| v.as_integer())
}

/// Convert an i128 to a bounded u8.
/// A NET/ROM quality: 1 to 255.
fn to_quality(value: i128, parent: &str, field: &'static str) -> Result<Quality, ConfigError> {
    u8::try_from(value)
        .ok()
        .and_then(Quality::new)
        .ok_or(ConfigError::OutOfRange {
            node: parent.to_owned(),
            field,
            value,
            range: "1..=255",
        })
}

fn to_u8(value: i128, parent: &str, field: &'static str) -> Result<u8, ConfigError> {
    u8::try_from(value).map_err(|_| ConfigError::OutOfRange {
        node: parent.to_owned(),
        field,
        value,
        range: "0..=255",
    })
}

/// Convert an i128 to a bounded u16.
fn to_u16(value: i128, parent: &str, field: &'static str) -> Result<u16, ConfigError> {
    u16::try_from(value).map_err(|_| ConfigError::OutOfRange {
        node: parent.to_owned(),
        field,
        value,
        range: "0..=65535",
    })
}

/// Convert an i128 to a bounded usize.
fn to_usize(value: i128, parent: &str, field: &'static str) -> Result<usize, ConfigError> {
    usize::try_from(value).map_err(|_| ConfigError::OutOfRange {
        node: parent.to_owned(),
        field,
        value,
        range: "0..=usize::MAX",
    })
}

/// Convert an i128 to a non-negative millisecond Duration.
fn to_duration_ms(value: i128, parent: &str, field: &'static str) -> Result<Duration, ConfigError> {
    let ms = u64::try_from(value).map_err(|_| ConfigError::OutOfRange {
        node: parent.to_owned(),
        field,
        value,
        range: "0..=2^64-1 (milliseconds)",
    })?;
    Ok(Duration::from_millis(ms))
}

/// Parse all positional string arguments from a KDL node as enum values.
///
/// At least one value is required. Handles both single (`modulation "AFSK1200"`)
/// and multi-value (`framing "HDLC" "FX25" "IL2P"`) forms.
fn parse_multi_enum<T: std::str::FromStr<Err = ()> + Copy>(
    doc: &kdl::KdlDocument,
    parent: &str,
    field: &'static str,
) -> Result<Vec<T>, ConfigError> {
    let node = doc.get(field).ok_or_else(|| ConfigError::MissingField {
        node: parent.to_owned(),
        field,
    })?;

    let mut values = Vec::new();
    for entry in node.entries() {
        if entry.name().is_some() {
            continue; // Skip named properties.
        }
        let s = entry
            .value()
            .as_string()
            .ok_or_else(|| ConfigError::WrongType {
                node: parent.to_owned(),
                field,
                expected: "string arguments",
            })?;
        let val: T = s.parse().map_err(|()| ConfigError::InvalidValue {
            node: parent.to_owned(),
            field,
            value: s.to_owned(),
            reason: format!("unknown {field} type"),
        })?;
        values.push(val);
    }

    if values.is_empty() {
        return Err(ConfigError::MissingField {
            node: parent.to_owned(),
            field,
        });
    }
    Ok(values)
}

// ---------------------------------------------------------------------------
// Parsing implementation
// ---------------------------------------------------------------------------

impl Config {
    /// Parse a KDL document into a typed `Config`.
    pub(crate) fn from_kdl(doc: &kdl::KdlDocument) -> Result<Self, ConfigError> {
        let node = parse_node(doc)?;
        let sessions = parse_sessions(doc)?;
        let modems = parse_modems(doc)?;
        let ports = parse_ports(doc)?;
        check_ports_on_modems(&modems, &ports)?;
        let netrom = parse_netrom(doc, &ports)?;
        let rose = parse_rose(doc, &ports)?;
        let bridge = parse_bridge(doc)?;

        // Validate bridge links reference existing ports and aren't self-links.
        if let Some(ref br) = bridge {
            for (a, b) in &br.links {
                if a == b {
                    return Err(ConfigError::InvalidValue {
                        node: "bridge link".into(),
                        field: "ports",
                        value: a.clone(),
                        reason: "cannot link a port to itself".into(),
                    });
                }
                if !ports.contains_key(a) {
                    return Err(ConfigError::InvalidValue {
                        node: "bridge link".into(),
                        field: "first port",
                        value: a.clone(),
                        reason: "port does not exist".into(),
                    });
                }
                if !ports.contains_key(b) {
                    return Err(ConfigError::InvalidValue {
                        node: "bridge link".into(),
                        field: "second port",
                        value: b.clone(),
                        reason: "port does not exist".into(),
                    });
                }
            }
        }

        let peers = parse_peers(doc)?;

        // The NET/ROM node's callsign must be one a port answers on:
        // it goes out in the NODES broadcasts, and a neighbour reaches
        // the node by placing an AX.25 link to the callsign it was
        // advertised at, so one no port answers on would be advertised
        // to the whole network and take no link.
        let answered: Vec<station::Id> = ports
            .values()
            .flat_map(|p| {
                std::iter::once(p.callsign.unwrap_or(station::Id::from(node.callsign)))
                    .chain(p.digipeat_aliases.iter().copied())
            })
            .collect();
        if let Some(id) = netrom.as_ref().and_then(|n| n.callsign)
            && !answered.contains(&id)
        {
            return Err(ConfigError::InvalidValue {
                node: "netrom".into(),
                field: "callsign",
                value: id.to_string(),
                reason: format!(
                    "no port answers on it; the ports answer on {}",
                    answered
                        .iter()
                        .map(station::Id::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        }

        Ok(Config {
            node,
            sessions,
            modems,
            ports,
            netrom,
            rose,
            bridge,
            peers,
        })
    }

    /// Parse a KDL string into a typed `Config`.
    pub(crate) fn parse(input: &str) -> Result<Self, ConfigError> {
        let doc: kdl::KdlDocument = input.parse()?;
        Self::from_kdl(&doc)
    }
}

fn parse_node(doc: &kdl::KdlDocument) -> Result<NodeConfig, ConfigError> {
    let node = require_node(doc, "node")?;
    let children = node.children().ok_or_else(|| ConfigError::MissingField {
        node: "node".into(),
        field: "children block",
    })?;

    let callsign_str = require_str_arg(children, "node", "callsign")?;
    let callsign = Callsign::try_from(callsign_str).map_err(|e| ConfigError::InvalidValue {
        node: "node".into(),
        field: "callsign",
        value: callsign_str.to_owned(),
        reason: e.to_string(),
    })?;

    let hamaddr_str = require_str_arg(children, "node", "hamaddr")?;
    let hamaddr =
        HamAddr::try_from_callsign(hamaddr_str).map_err(|e| ConfigError::InvalidValue {
            node: "node".into(),
            field: "hamaddr",
            value: hamaddr_str.to_owned(),
            reason: e.to_string(),
        })?;

    let alias = match children
        .get("alias")
        .and_then(|n| n.get(0))
        .and_then(|v| v.as_string())
    {
        Some(text) => Alias::new(text).ok_or_else(|| ConfigError::InvalidValue {
            node: "node".into(),
            field: "alias",
            value: text.to_owned(),
            reason: "an alias is one to six characters".into(),
        })?,
        None => Alias::BLANK,
    };

    let telemetry = children
        .get("telemetry")
        .and_then(|n| n.get(0))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let max_links = match opt_int(children, "max-links") {
        Some(v) => to_usize(v, "node", "max-links")?,
        None => crate::switch::DEFAULT_MAX_LINKS,
    };

    Ok(NodeConfig {
        callsign,
        hamaddr,
        alias,
        telemetry,
        max_links,
    })
}

/// The one `address` node of `children`, whose first argument names
/// its kind.  A second address is refused with `only` as the reason.
fn address_node<'a>(
    children: &'a kdl::KdlDocument,
    label: &str,
    only: &str,
) -> Result<&'a kdl::KdlNode, ConfigError> {
    let mut addresses = children
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "address");
    let node = addresses.next().ok_or_else(|| ConfigError::MissingField {
        node: label.to_owned(),
        field: "address",
    })?;
    if let Some(second) = addresses.next() {
        return Err(ConfigError::InvalidValue {
            node: label.to_owned(),
            field: "address",
            value: address_kind(second).to_owned(),
            reason: only.to_owned(),
        });
    }
    Ok(node)
}

/// The kind an `address` node names: its first argument.
fn address_kind(node: &kdl::KdlNode) -> &str {
    node.get(0).and_then(|v| v.as_string()).unwrap_or_default()
}

/// The string after the kind of an `address` node.
fn address_value<'a>(
    node: &'a kdl::KdlNode,
    label: &str,
    field: &'static str,
    expected: &'static str,
) -> Result<&'a str, ConfigError> {
    node.get(1)
        .and_then(|v| v.as_string())
        .ok_or_else(|| ConfigError::WrongType {
            node: label.to_owned(),
            field,
            expected,
        })
}

/// `sessions { address tcp "host" port }` or `sessions { address unix
/// "path" }`: where the session daemon reaches this node.
fn parse_sessions(doc: &kdl::KdlDocument) -> Result<crate::listen::Listen, ConfigError> {
    let node = require_node(doc, "sessions")?;
    let children = node.children().ok_or_else(|| ConfigError::MissingField {
        node: "sessions".into(),
        field: "children block",
    })?;
    let address = address_node(
        children,
        "sessions",
        "the session interface is served in one place",
    )?;
    match address_kind(address) {
        "tcp" => {
            let host = address_value(address, "sessions", "address tcp", "a host")?;
            let port = address.get(2).and_then(|v| v.as_integer()).ok_or_else(|| {
                ConfigError::WrongType {
                    node: "sessions".into(),
                    field: "address tcp",
                    expected: "a port",
                }
            })?;
            let port = u16::try_from(port).map_err(|_| ConfigError::OutOfRange {
                node: "sessions".into(),
                field: "address tcp",
                value: port,
                range: "0..=65535",
            })?;
            let ip: std::net::IpAddr = host.parse().map_err(|_| ConfigError::InvalidValue {
                node: "sessions".into(),
                field: "address tcp",
                value: host.to_owned(),
                reason: "expected an IP address".into(),
            })?;
            Ok(crate::listen::Listen::Tcp(std::net::SocketAddr::new(
                ip, port,
            )))
        }
        "unix" => {
            let path = address_value(address, "sessions", "address unix", "a path")?;
            Ok(crate::listen::Listen::Unix(path.into()))
        }
        other => Err(ConfigError::InvalidValue {
            node: "sessions".into(),
            field: "address",
            value: other.to_owned(),
            reason: "expected tcp or unix".into(),
        }),
    }
}

fn parse_modems(doc: &kdl::KdlDocument) -> Result<BTreeMap<String, ModemConfig>, ConfigError> {
    let mut modems = BTreeMap::new();
    for node in doc.nodes().iter().filter(|n| n.name().value() == "modem") {
        let name = node
            .get(0)
            .and_then(|v| v.as_string())
            .ok_or_else(|| ConfigError::MissingField {
                node: "modem".into(),
                field: "name (first argument)",
            })?
            .to_owned();
        let label = format!("modem \"{name}\"");
        let children = node.children().ok_or_else(|| ConfigError::MissingField {
            node: label.clone(),
            field: "children block",
        })?;
        let address = address_node(children, &label, "a modem is at one address")?;
        let address = match address_kind(address) {
            "unix" => {
                ModemAddress::Unix(address_value(address, &label, "address unix", "a path")?.into())
            }
            "url" => {
                let url = address_value(address, &label, "address url", "a URL")?;
                ModemAddress::url(url).map_err(|reason| ConfigError::InvalidValue {
                    node: label.clone(),
                    field: "address url",
                    value: url.to_owned(),
                    reason,
                })?
            }
            other => {
                return Err(ConfigError::InvalidValue {
                    node: label.clone(),
                    field: "address",
                    value: other.to_owned(),
                    reason: "expected unix or url".into(),
                });
            }
        };
        if modems.contains_key(&name) {
            return Err(ConfigError::InvalidValue {
                node: "modem".into(),
                field: "name",
                value: name,
                reason: "duplicate modem name".into(),
            });
        }
        modems.insert(name.clone(), ModemConfig { name, address });
    }
    if modems.is_empty() {
        return Err(ConfigError::MissingNode("modem"));
    }
    Ok(modems)
}

/// Every port is on a channel of a modem in the table, every modem
/// has a port on it, and no channel has two ports.
fn check_ports_on_modems(
    modems: &BTreeMap<String, ModemConfig>,
    ports: &BTreeMap<String, PortConfig>,
) -> Result<(), ConfigError> {
    let mut on_channel: BTreeMap<(&str, &str), &str> = BTreeMap::new();
    for port in ports.values() {
        if !modems.contains_key(&port.modem) {
            return Err(ConfigError::InvalidValue {
                node: format!("port \"{}\"", port.name),
                field: "modem",
                value: port.modem.clone(),
                reason: format!(
                    "no such modem; the modems are {}",
                    modems
                        .keys()
                        .map(|name| format!("\"{name}\""))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        }
        if let Some(other) = on_channel.insert((&port.modem, &port.channel), &port.name) {
            return Err(ConfigError::InvalidValue {
                node: format!("port \"{}\"", port.name),
                field: "channel",
                value: port.channel.clone(),
                reason: format!("already port \"{other}\" on modem \"{}\"", port.modem),
            });
        }
    }
    if let Some(unused) = modems
        .keys()
        .find(|name| !ports.values().any(|p| &p.modem == *name))
    {
        return Err(ConfigError::InvalidValue {
            node: "modem".into(),
            field: "name",
            value: unused.clone(),
            reason: "no port is on it".into(),
        });
    }
    Ok(())
}

fn parse_ports(doc: &kdl::KdlDocument) -> Result<BTreeMap<String, PortConfig>, ConfigError> {
    let mut ports = BTreeMap::new();

    for (at, node) in doc
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "port")
        .enumerate()
    {
        // A port is numbered by where it stands in the file, so no
        // two can claim one number and none can be left out.
        // The top number is the loopback's, which no port may take.
        let number = u16::try_from(at + 1)
            .ok()
            .filter(|&n| n <= port::HIGHEST)
            .and_then(port::Id::new)
            .ok_or(ConfigError::OutOfRange {
                node: "port".into(),
                field: "count",
                value: at as i128 + 1,
                range: "1..=65534",
            })?;
        let port = parse_port(node, number)?;
        if ports.contains_key(&port.name) {
            return Err(ConfigError::InvalidValue {
                node: "port".into(),
                field: "name",
                value: port.name,
                reason: "duplicate port name".into(),
            });
        }
        ports.insert(port.name.clone(), port);
    }

    if ports.is_empty() {
        return Err(ConfigError::MissingNode("port"));
    }

    Ok(ports)
}

fn parse_port(node: &kdl::KdlNode, number: port::Id) -> Result<PortConfig, ConfigError> {
    let name = node
        .get(0)
        .and_then(|v| v.as_string())
        .ok_or_else(|| ConfigError::MissingField {
            node: "port".into(),
            field: "name (first argument)",
        })?
        .to_owned();

    let children = node.children().ok_or_else(|| ConfigError::MissingField {
        node: format!("port \"{name}\""),
        field: "children block",
    })?;

    let port_label = format!("port \"{name}\"");

    let modem = require_str_arg(children, &port_label, "modem")?.to_owned();
    let channel = require_str_arg(children, &port_label, "channel")?.to_owned();

    let callsign = match opt_str_arg(children, "callsign") {
        Some(s) => {
            let id = station::Id::try_from(s).map_err(|e| ConfigError::InvalidValue {
                node: port_label.clone(),
                field: "callsign",
                value: s.to_owned(),
                reason: e.to_string(),
            })?;
            Some(id)
        }
        None => None,
    };
    let hamaddr = match opt_str_arg(children, "hamaddr") {
        Some(s) => Some(
            HamAddr::try_from_callsign(s).map_err(|e| ConfigError::InvalidValue {
                node: port_label.clone(),
                field: "hamaddr",
                value: s.to_owned(),
                reason: e.to_string(),
            })?,
        ),
        None => None,
    };

    let medium = match opt_int(children, "rate") {
        Some(_) if children.get("modulation").is_some() || children.get("framing").is_some() => {
            return Err(ConfigError::InvalidValue {
                node: port_label.clone(),
                field: "rate",
                value: "with modulation or framing".into(),
                reason: "a port on a wire has a rate, and a radio a modulation and framing".into(),
            });
        }
        Some(rate) => Medium::Wire {
            rate: u32::try_from(rate)
                .ok()
                .and_then(NonZeroU32::new)
                .ok_or_else(|| ConfigError::OutOfRange {
                    node: port_label.clone(),
                    field: "rate",
                    value: rate,
                    range: "1..=4294967295 (bits per second)",
                })?,
        },
        None => radio(children, &port_label)?,
    };
    let ax25 = parse_ax25_params(children, &port_label)?;

    let digipeat_aliases = parse_digipeat_aliases(children, &port_label)?;
    let digipeat_to = match opt_int(children, "digipeat-to") {
        Some(n) => Some(u16::try_from(n).ok().and_then(port::Id::new).ok_or(
            ConfigError::OutOfRange {
                node: port_label.clone(),
                field: "digipeat-to",
                value: n,
                range: "1..=65535",
            },
        )?),
        None => None,
    };

    let netrom = parse_port_netrom(children, &port_label)?;
    let arngll = parse_port_arngll(children, &port_label)?;

    Ok(PortConfig {
        name,
        number,
        modem,
        channel,
        callsign,
        hamaddr,
        medium,
        ax25,
        digipeat_aliases,
        digipeat_to,
        netrom,
        arngll,
    })
}

/// A radio port's modulations and framings, and the defaults among
/// them: explicit, or the first listed.
fn radio(children: &kdl::KdlDocument, port_label: &str) -> Result<Medium, ConfigError> {
    let modulations = parse_multi_enum::<Modulation>(children, port_label, "modulation")?;
    let framings = parse_multi_enum::<Framing>(children, port_label, "framing")?;

    // Defaults: explicit override or first listed.  Must be in the supported list.
    let default_modulation = match opt_str_arg(children, "default-modulation") {
        Some(s) => {
            let m: Modulation = s.parse().map_err(|()| ConfigError::InvalidValue {
                node: port_label.to_owned(),
                field: "default-modulation",
                value: s.to_owned(),
                reason: "unknown modulation type".into(),
            })?;
            if !modulations.contains(&m) {
                return Err(ConfigError::InvalidValue {
                    node: port_label.to_owned(),
                    field: "default-modulation",
                    value: s.to_owned(),
                    reason: "not in supported modulations list".into(),
                });
            }
            m
        }
        None => modulations[0],
    };
    let default_framing = match opt_str_arg(children, "default-framing") {
        Some(s) => {
            let f: Framing = s.parse().map_err(|()| ConfigError::InvalidValue {
                node: port_label.to_owned(),
                field: "default-framing",
                value: s.to_owned(),
                reason: "unknown framing type".into(),
            })?;
            if !framings.contains(&f) {
                return Err(ConfigError::InvalidValue {
                    node: port_label.to_owned(),
                    field: "default-framing",
                    value: s.to_owned(),
                    reason: "not in supported framings list".into(),
                });
            }
            f
        }
        None => framings[0],
    };
    Ok(Medium::Radio {
        modulations,
        framings,
        default_modulation,
        default_framing,
    })
}

fn parse_arngll_security(node: &kdl::KdlNode, parent: &str) -> Result<ArngllSecurity, ConfigError> {
    use protocol::arngll::MicLen;
    use protocol::arngll::security::Key;
    let label = format!("{parent} security");
    let empty = kdl::KdlDocument::new();
    let children = node.children().unwrap_or(&empty);
    let mic = match opt_int(children, "mic") {
        None | Some(8) => MicLen::Octets8,
        Some(4) => MicLen::Octets4,
        Some(12) => MicLen::Octets12,
        Some(16) => MicLen::Octets16,
        Some(other) => {
            return Err(ConfigError::OutOfRange {
                node: label,
                field: "mic",
                value: other,
                range: "4, 8, 12 or 16 octets",
            });
        }
    };
    let counter_file = opt_str_arg(children, "counter-file")
        .ok_or_else(|| ConfigError::MissingField {
            node: label.clone(),
            field: "counter-file",
        })?
        .into();
    let key = |node: &kdl::KdlNode| -> Result<Key, ConfigError> {
        let text = node.get(0).and_then(|v| v.as_string()).unwrap_or_default();
        let invalid = || ConfigError::InvalidValue {
            node: label.clone(),
            field: "key",
            value: text.to_owned(),
            reason: "an AES-128 key is 32 hexadecimal digits".into(),
        };
        let mut octets = [0u8; 16];
        if text.len() != 32 || !text.is_ascii() {
            return Err(invalid());
        }
        for (octet, pair) in octets.iter_mut().zip(text.as_bytes().chunks(2)) {
            let pair = std::str::from_utf8(pair).map_err(|_| invalid())?;
            *octet = u8::from_str_radix(pair, 16).map_err(|_| invalid())?;
        }
        Ok(Key::new(octets))
    };
    let mut pair_keys = std::collections::HashMap::new();
    let mut index_keys = BTreeMap::new();
    for node in children
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "key")
    {
        match (node.get("peer"), node.get("index")) {
            (Some(peer), None) => {
                let peer = peer.as_string().unwrap_or_default();
                let addr =
                    HamAddr::try_from_callsign(peer).map_err(|e| ConfigError::InvalidValue {
                        node: label.clone(),
                        field: "key peer",
                        value: peer.to_owned(),
                        reason: e.to_string(),
                    })?;
                pair_keys.insert(addr, key(node)?);
            }
            (None, Some(index)) => {
                let index = index
                    .as_integer()
                    .and_then(|i| u8::try_from(i).ok())
                    .ok_or_else(|| ConfigError::InvalidValue {
                        node: label.clone(),
                        field: "key index",
                        value: index.to_string(),
                        reason: "an index is 0-255".into(),
                    })?;
                index_keys.insert(index, key(node)?);
            }
            _ => {
                return Err(ConfigError::InvalidValue {
                    node: label.clone(),
                    field: "key",
                    value: node.to_string(),
                    reason: "a key names a peer= or an index=, and not both".into(),
                });
            }
        }
    }
    let send_key = match opt_int(children, "send-index") {
        None => None,
        Some(v) => {
            let named = u8::try_from(v)
                .ok()
                .and_then(|i| index_keys.get(&i).map(|key| (i, key.clone())));
            Some(named.ok_or(ConfigError::OutOfRange {
                node: label.clone(),
                field: "send-index",
                value: v,
                range: "an index a key names",
            })?)
        }
    };
    Ok(ArngllSecurity {
        mic,
        counter_file,
        pair_keys,
        index_keys,
        send_key,
    })
}

fn parse_port_arngll(doc: &kdl::KdlDocument, parent: &str) -> Result<PortArngll, ConfigError> {
    let Some(node) = doc.get("arngll") else {
        return Ok(PortArngll::default());
    };
    let label = format!("{parent} arngll");
    let mut policy = PortArngll::default();
    if let Some(children) = node.children() {
        if let Some(v) = opt_int(children, "ack-timeout") {
            policy.ack_timeout = to_duration_ms(v, &label, "ack-timeout")?;
        }
        if let Some(v) = opt_int(children, "retries") {
            policy.retries = to_u8(v, &label, "retries")?;
        }
        if let Some(v) = opt_int(children, "beacon-interval") {
            let seconds =
                u64::try_from(v)
                    .ok()
                    .filter(|&s| s > 0)
                    .ok_or(ConfigError::OutOfRange {
                        node: label.clone(),
                        field: "beacon-interval",
                        value: v,
                        range: "1..",
                    })?;
            policy.beacon_interval = Some(Duration::from_secs(seconds));
        }
        if let Some(v) = opt_int(children, "protocol") {
            policy.protocol = u32::try_from(v)
                .ok()
                .filter(|&p| p <= protocol::arngll::beacon::MAX_PROTOCOL)
                .ok_or(ConfigError::OutOfRange {
                    node: label.clone(),
                    field: "protocol",
                    value: v,
                    range: "0..=2097151",
                })?;
        }
        if let Some(name) = opt_str_arg(children, "network-name") {
            if name.len() > 16 {
                return Err(ConfigError::InvalidValue {
                    node: label.clone(),
                    field: "network-name",
                    value: name.to_owned(),
                    reason: "at most 16 bytes".into(),
                });
            }
            policy.network_name = Some(name.to_owned());
        }
        if let Some(v) = opt_int(children, "netid") {
            policy.netid = Some(to_u16(v, &label, "netid")?);
        }
        if let Some(security) = children.get("security") {
            policy.security = Some(parse_arngll_security(security, &label)?);
        }
    }
    Ok(policy)
}

fn parse_port_netrom(doc: &kdl::KdlDocument, parent: &str) -> Result<PortNetrom, ConfigError> {
    let Some(node) = doc.get("netrom") else {
        return Ok(PortNetrom::default());
    };
    let label = format!("{parent} netrom");
    let mut policy = PortNetrom::default();
    if let Some(children) = node.children() {
        if let Some(enabled) = children.get("enabled").and_then(|n| n.get(0)) {
            policy.enabled = enabled.as_bool().ok_or_else(|| ConfigError::InvalidValue {
                node: label.clone(),
                field: "enabled",
                value: enabled.to_string(),
                reason: "expected #true or #false".into(),
            })?;
        }
        if let Some(v) = opt_int(children, "quality") {
            policy.quality = Some(to_quality(v, &label, "quality")?);
        }
        if let Some(normalize) = children.get("normalize").and_then(|n| n.get(0)) {
            policy.normalize = normalize
                .as_bool()
                .ok_or_else(|| ConfigError::InvalidValue {
                    node: label.clone(),
                    field: "normalize",
                    value: normalize.to_string(),
                    reason: "expected #true or #false".into(),
                })?;
        }
    }
    Ok(policy)
}

fn parse_ax25_params(doc: &kdl::KdlDocument, parent: &str) -> Result<Ax25Params, ConfigError> {
    let mut params = Ax25Params::default();

    if let Some(v) = opt_int(doc, "t1") {
        params.t1 = to_duration_ms(v, parent, "t1")?;
    }
    if let Some(v) = opt_int(doc, "t2") {
        params.t2 = to_duration_ms(v, parent, "t2")?;
    }
    if let Some(v) = opt_int(doc, "t3") {
        params.t3 = to_duration_ms(v, parent, "t3")?;
    }
    if let Some(v) = opt_int(doc, "n2") {
        params.n2 = to_u8(v, parent, "n2")?;
    }
    if let Some(v) = opt_int(doc, "xid-retries") {
        params.xid_retries = to_u8(v, parent, "xid-retries")?;
    }
    if let Some(v) = opt_int(doc, "max-frame-size") {
        params.max_frame_size = to_u16(v, parent, "max-frame-size")?;
    }
    if let Some(v) = opt_int(doc, "window-size") {
        params.window_size = to_u8(v, parent, "window-size")?;
    }
    if let Some(v) = opt_int(doc, "kill-timeout") {
        params.kill_timeout_secs = to_u16(v, parent, "kill-timeout")?;
    }
    if let Some(v) = opt_int(doc, "frame-lifetime") {
        params.frame_lifetime = Some(to_duration_ms(v, parent, "frame-lifetime")?);
    }
    if let Some(node) = doc.get("dama-slave") {
        params.dama_slave =
            node.get(0)
                .and_then(|v| v.as_bool())
                .ok_or_else(|| ConfigError::InvalidValue {
                    node: parent.to_owned(),
                    field: "dama-slave",
                    value: node.to_string(),
                    reason: "expected #true or #false".into(),
                })?;
    }

    validate_ax25_params(&params, parent)?;
    Ok(params)
}

/// Domain-level validation of AX.25 parameters.
fn validate_ax25_params(params: &Ax25Params, parent: &str) -> Result<(), ConfigError> {
    let reject = |field: &'static str, value: String, reason: String| ConfigError::InvalidValue {
        node: parent.to_owned(),
        field,
        value,
        reason,
    };

    if params.t1.is_zero() {
        return Err(reject("t1", "0".into(), "must be greater than zero".into()));
    }
    if params.t2 >= params.t1 {
        return Err(reject(
            "t2",
            params.t2.as_millis().to_string(),
            format!("must be less than t1 ({}ms)", params.t1.as_millis(),),
        ));
    }
    if params
        .frame_lifetime
        .is_some_and(|lifetime| lifetime.is_zero())
    {
        return Err(reject(
            "frame-lifetime",
            "0".into(),
            "must be greater than zero".into(),
        ));
    }
    if params.n2 == 0 {
        return Err(reject("n2", "0".into(), "must be greater than zero".into()));
    }
    if params.max_frame_size == 0 {
        return Err(reject(
            "max-frame-size",
            "0".into(),
            "must be greater than zero".into(),
        ));
    }
    if params.window_size == 0 || params.window_size > 7 {
        return Err(reject(
            "window-size",
            params.window_size.to_string(),
            "must be 1..=7 (Mod8 maximum)".into(),
        ));
    }

    Ok(())
}

fn parse_digipeat_aliases(
    doc: &kdl::KdlDocument,
    parent: &str,
) -> Result<Vec<station::Id>, ConfigError> {
    let node = match doc.get("digipeat-aliases") {
        Some(n) => n,
        None => return Ok(Vec::new()),
    };

    let mut aliases = Vec::new();
    for entry in node.entries() {
        // Only positional arguments.
        if entry.name().is_some() {
            continue;
        }
        let s = entry
            .value()
            .as_string()
            .ok_or_else(|| ConfigError::WrongType {
                node: parent.to_owned(),
                field: "digipeat-aliases",
                expected: "string arguments",
            })?;
        let id = station::Id::try_from(s).map_err(|e| ConfigError::InvalidValue {
            node: parent.to_owned(),
            field: "digipeat-aliases",
            value: s.to_owned(),
            reason: e.to_string(),
        })?;
        aliases.push(id);
    }

    Ok(aliases)
}

/// Parse the optional `peers {}` block, which names the AX.25 version
/// a station is taken to speak.
///
/// `auto` negotiates first and is the default for a station with no
/// entry; `v20` opens with SABM and asks nothing; `v20+` opens with
/// SABME and asks nothing, which is what Linux `net/ax25` wants; `v22`
/// negotiates and will not settle for less.
///
/// ```kdl
/// peers {
///     "TM-D710" "v20"
///     "LINUX-1" "v20+"
///     "NJ7P" "v22"
/// }
/// ```
fn parse_peers(
    doc: &kdl::KdlDocument,
) -> Result<BTreeMap<station::Id, protocol::ax25::Version>, ConfigError> {
    use protocol::ax25::Version;

    let node = match doc.get("peers") {
        Some(n) => n,
        None => return Ok(BTreeMap::new()),
    };

    let children = match node.children() {
        Some(c) => c,
        None => return Ok(BTreeMap::new()),
    };

    let mut peers = BTreeMap::new();
    for entry in children.nodes() {
        let callsign = entry.name().value().to_string();
        let id =
            station::Id::try_from(callsign.as_str()).map_err(|e| ConfigError::InvalidValue {
                node: "peers".into(),
                field: "callsign",
                value: callsign.clone(),
                reason: e.to_string(),
            })?;

        let mode_str =
            entry
                .get(0)
                .and_then(|v| v.as_string())
                .ok_or_else(|| ConfigError::MissingField {
                    node: format!("peers {callsign}"),
                    field: "mode",
                })?;

        let mode = match mode_str {
            "v20" => Version::V20,
            "v20+" => Version::V20Plus,
            "v22" => Version::V22,
            "auto" => Version::Auto,
            other => {
                return Err(ConfigError::InvalidValue {
                    node: "peers".into(),
                    field: "mode",
                    value: other.to_string(),
                    reason: "expected v20, v20+, v22, or auto".into(),
                });
            }
        };

        peers.insert(id, mode);
    }

    Ok(peers)
}

/// The `rose` block: `address`, optional `callsign`, `route "<prefix>"
/// via="CALL" port=N` lines (the mask is the prefix's digits unless
/// `mask=` says), and the call's timers in seconds (`t1`, `t2`, `t3`,
/// `hold-back`, `idle`) and `window`.
/// The port a route names, by name.  A route naming a port the file
/// does not define is a configuration error: it would be a route to
/// nowhere.
fn named_port(
    node: &kdl::KdlNode,
    label: &str,
    ports: &BTreeMap<String, PortConfig>,
) -> Result<port::Id, ConfigError> {
    let name = node
        .get("port")
        .and_then(|v| v.as_string())
        .ok_or_else(|| ConfigError::MissingField {
            node: label.to_owned(),
            field: "port",
        })?;
    ports.get(name).map(|port| port.number).ok_or_else(|| {
        let known: Vec<String> = ports.keys().map(|n| format!("\"{n}\"")).collect();
        ConfigError::InvalidValue {
            node: label.to_owned(),
            field: "port",
            value: name.to_owned(),
            reason: format!("no such port; the ports are {}", known.join(", ")),
        }
    })
}

fn parse_rose(
    doc: &kdl::KdlDocument,
    ports: &BTreeMap<String, PortConfig>,
) -> Result<Option<RoseConfig>, ConfigError> {
    let Some(node) = doc.get("rose") else {
        return Ok(None);
    };
    let children = node.children().ok_or_else(|| ConfigError::MissingField {
        node: "rose".into(),
        field: "children block",
    })?;
    let address_str = require_str_arg(children, "rose", "address")?;
    let address = RoseAddress::parse_str(address_str).map_err(|e| ConfigError::InvalidValue {
        node: "rose".into(),
        field: "address",
        value: address_str.to_owned(),
        reason: e.to_string(),
    })?;
    let mut routes = Vec::new();
    for route in children
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "route")
    {
        let prefix_str =
            route
                .get(0)
                .and_then(|v| v.as_string())
                .ok_or(ConfigError::MissingField {
                    node: "rose route".into(),
                    field: "prefix (first argument)",
                })?;
        let digits = u8::try_from(prefix_str.len())
            .ok()
            .and_then(Mask::new)
            .filter(|mask| mask.digits() > 0 && prefix_str.bytes().all(|b| b.is_ascii_digit()));
        let Some(digits) = digits else {
            return Err(ConfigError::InvalidValue {
                node: "rose route".into(),
                field: "prefix",
                value: prefix_str.to_owned(),
                reason: "1 to 10 digits".into(),
            });
        };
        let padded = format!("{prefix_str:0<10}");
        let prefix = RoseAddress::parse_str(&padded).map_err(|e| ConfigError::InvalidValue {
            node: "rose route".into(),
            field: "prefix",
            value: prefix_str.to_owned(),
            reason: e.to_string(),
        })?;
        let mask = match route.get("mask").and_then(|v| v.as_integer()) {
            Some(m) => Mask::new(to_u8(m, "rose route", "mask")?).ok_or_else(|| {
                ConfigError::InvalidValue {
                    node: "rose route".into(),
                    field: "mask",
                    value: m.to_string(),
                    reason: "0 to 10 digits".into(),
                }
            })?,
            None => digits,
        };
        let via =
            route
                .get("via")
                .and_then(|v| v.as_string())
                .ok_or(ConfigError::MissingField {
                    node: "rose route".into(),
                    field: "via",
                })?;
        let neighbour = station::Id::try_from(via).map_err(|e| ConfigError::InvalidValue {
            node: "rose route".into(),
            field: "via",
            value: via.to_owned(),
            reason: e.to_string(),
        })?;
        let port = named_port(route, "rose route", ports)?;
        routes.push(RoseRoute {
            prefix,
            mask,
            neighbour,
            port,
        });
    }
    let mut params = protocol::rose::state::Params::default();
    let secs = |field: &'static str, into: &mut Duration| -> Result<(), ConfigError> {
        if let Some(v) = opt_int(children, field) {
            *into = Duration::from_secs(u64::try_from(v).map_err(|_| ConfigError::OutOfRange {
                node: "rose".into(),
                field,
                value: v,
                range: "0.. (seconds)",
            })?);
        }
        Ok(())
    };
    secs("t1", &mut params.t1)?;
    secs("t2", &mut params.t2)?;
    secs("t3", &mut params.t3)?;
    secs("hold-back", &mut params.hold_back)?;
    if let Some(v) = opt_int(children, "idle") {
        let idle = u64::try_from(v).map_err(|_| ConfigError::OutOfRange {
            node: "rose".into(),
            field: "idle",
            value: v,
            range: "0.. (seconds)",
        })?;
        params.idle = (idle > 0).then(|| Duration::from_secs(idle));
    }
    if let Some(v) = opt_int(children, "window") {
        params.window = protocol::rose::state::Window::new(to_u8(v, "rose", "window")?).ok_or(
            ConfigError::OutOfRange {
                node: "rose".into(),
                field: "window",
                value: v,
                range: "1..=7",
            },
        )?;
    }
    let max_calls = match opt_int(children, "max-calls") {
        None => MaxCalls::default(),
        Some(v) => u16::try_from(v)
            .ok()
            .and_then(|n| MaxCalls::try_from(n).ok())
            .ok_or(ConfigError::OutOfRange {
                node: "rose".into(),
                field: "max-calls",
                value: v,
                range: "1..=4095",
            })?,
    };
    Ok(Some(RoseConfig {
        address,
        routes,
        params,
        max_calls,
    }))
}

fn parse_netrom(
    doc: &kdl::KdlDocument,
    ports: &BTreeMap<String, PortConfig>,
) -> Result<Option<NetromConfig>, ConfigError> {
    let node = match doc.get("netrom") {
        Some(n) => n,
        None => return Ok(None),
    };

    let children = node.children().ok_or_else(|| ConfigError::MissingField {
        node: "netrom".into(),
        field: "children block",
    })?;

    let callsign = match opt_str_arg(children, "callsign") {
        Some(s) => Some(
            station::Id::try_from(s).map_err(|e| ConfigError::InvalidValue {
                node: "netrom".into(),
                field: "callsign",
                value: s.to_owned(),
                reason: e.to_string(),
            })?,
        ),
        None => None,
    };
    let quality_val = require_int(children, "netrom", "quality")?;
    let quality = to_quality(quality_val, "netrom", "quality")?;

    let interval_val = require_int(children, "netrom", "broadcast-interval")?;
    let broadcast_interval =
        Duration::from_secs(
            u64::try_from(interval_val).map_err(|_| ConfigError::OutOfRange {
                node: "netrom".into(),
                field: "broadcast-interval",
                value: interval_val,
                range: "0..=2^64-1 (seconds)",
            })?,
        );

    let ttl_val = require_int(children, "netrom", "ttl")?;
    let ttl = to_u8(ttl_val, "netrom", "ttl")?;

    let min_q_val = require_int(children, "netrom", "min-quality")?;
    let min_quality = to_u8(min_q_val, "netrom", "min-quality")?;

    let max_dest_val = require_int(children, "netrom", "max-destinations")?;
    let max_destinations = to_u16(max_dest_val, "netrom", "max-destinations")?;

    let obs_val = require_int(children, "netrom", "obsolescence-init")?;
    let obsolescence_init = to_u8(obs_val, "netrom", "obsolescence-init")?;

    let ws_val = require_int(children, "netrom", "window-size")?;
    let window =
        u8::try_from(ws_val)
            .ok()
            .and_then(Window::new)
            .ok_or(ConfigError::OutOfRange {
                node: "netrom".into(),
                field: "window-size",
                value: ws_val,
                range: "1..=127",
            })?;

    let paclen = match opt_int(children, "paclen") {
        Some(v) => to_u16(v, "netrom", "paclen")?,
        None => 236,
    };
    let n2 = match opt_int(children, "n2") {
        Some(v) => to_u8(v, "netrom", "n2")?,
        None => 5,
    };
    let ack_delay = match opt_int(children, "ack-delay") {
        Some(v) => to_duration_ms(v, "netrom", "ack-delay")?,
        None => Duration::from_millis(1000),
    };

    let mut routes = Vec::new();
    for route in children
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "route")
    {
        let call =
            route
                .get(0)
                .and_then(|v| v.as_string())
                .ok_or_else(|| ConfigError::MissingField {
                    node: "netrom route".into(),
                    field: "callsign (first argument)",
                })?;
        let neighbor = station::Id::try_from(call).map_err(|e| ConfigError::InvalidValue {
            node: "netrom route".into(),
            field: "callsign",
            value: call.to_owned(),
            reason: e.to_string(),
        })?;
        let label = format!("netrom route \"{call}\"");
        let port = named_port(route, &label, ports)?;
        let quality_val = route
            .get("quality")
            .and_then(|v| v.as_integer())
            .ok_or_else(|| ConfigError::MissingField {
                node: label.clone(),
                field: "quality",
            })?;
        let quality = to_quality(quality_val, &label, "quality")?;
        let inp3 = match route.get("inp3") {
            Some(v) => v.as_bool().ok_or_else(|| ConfigError::InvalidValue {
                node: label.clone(),
                field: "inp3",
                value: v.to_string(),
                reason: "expected #true or #false".into(),
            })?,
            None => false,
        };
        routes.push(StaticRoute {
            neighbor,
            port,
            quality,
            inp3,
        });
    }

    let inp3 = match children.get("inp3") {
        None => None,
        Some(node) => {
            let mut inp3 = Inp3Config::default();
            if let Some(block) = node.children() {
                let secs = |field: &'static str, into: &mut Duration| -> Result<(), ConfigError> {
                    if let Some(v) = opt_int(block, field) {
                        let n = u64::try_from(v).map_err(|_| ConfigError::OutOfRange {
                            node: "netrom inp3".into(),
                            field,
                            value: v,
                            range: "0..=2^64-1 (seconds)",
                        })?;
                        *into = Duration::from_secs(n);
                    }
                    Ok(())
                };
                if let Some(v) = opt_int(block, "max-hops") {
                    inp3.max_hops = to_u8(v, "netrom inp3", "max-hops")?;
                }
                secs("max-rtt", &mut inp3.max_rtt)?;
                secs("rtt-interval", &mut inp3.rtt_interval)?;
                secs("rtt-timeout", &mut inp3.rtt_timeout)?;
                if let Some(v) = opt_int(block, "rtt-retries") {
                    inp3.rtt_retries = to_u8(v, "netrom inp3", "rtt-retries")?;
                }
                secs("negative-delay", &mut inp3.negative_delay)?;
                secs("positive-delay", &mut inp3.positive_delay)?;
                secs("rif-interval", &mut inp3.rif_interval)?;
            }
            Some(inp3)
        }
    };

    Ok(Some(NetromConfig {
        callsign,
        quality,
        broadcast_interval,
        ttl,
        min_quality,
        max_destinations,
        obsolescence_init,
        window,
        paclen,
        n2,
        ack_delay,
        routes,
        inp3,
    }))
}

fn parse_bridge(doc: &kdl::KdlDocument) -> Result<Option<BridgeConfig>, ConfigError> {
    let node = match doc.get("bridge") {
        Some(n) => n,
        None => return Ok(None),
    };

    let children = node.children().ok_or_else(|| ConfigError::MissingField {
        node: "bridge".into(),
        field: "children block",
    })?;

    let mut links = Vec::new();
    for child in children
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "link")
    {
        let a = child
            .get(0)
            .and_then(|v| v.as_string())
            .ok_or_else(|| ConfigError::MissingField {
                node: "bridge link".into(),
                field: "first port name",
            })?
            .to_owned();

        let b = child
            .get(1)
            .and_then(|v| v.as_string())
            .ok_or_else(|| ConfigError::MissingField {
                node: "bridge link".into(),
                field: "second port name",
            })?
            .to_owned();

        links.push((a, b));
    }

    Ok(Some(BridgeConfig { links }))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_modulation_says_its_baud_rate_and_how_it_is_spelled() {
        for (modulation, baud, spelled) in [
            (Modulation::Afsk1200, 1200, "AFSK1200"),
            (Modulation::G3ruh9600, 9600, "G3RUH9600"),
            (Modulation::Qpsk, 9600, "QPSK"),
            (Modulation::Oqpsk, 9600, "OQPSK"),
        ] {
            assert_eq!(modulation.baud_rate().get(), baud, "{spelled}");
            assert_eq!(modulation.to_string(), spelled);
        }
    }

    #[test]
    fn a_node_names_the_alias_it_is_known_by_and_has_none_unless_it_does() {
        let config = Config::parse(MINIMAL_CONFIG).expect("the minimal config parses");
        assert_eq!(
            config.node.alias,
            Alias::BLANK,
            "a node that names no alias advertises none"
        );

        let named = MINIMAL_CONFIG.replace(
            "    hamaddr \"VK3XX\"",
            "    hamaddr \"VK3XX\"\n    alias \"RELAY\"",
        );
        let config = Config::parse(&named).expect("an alias parses");
        assert_eq!(config.node.alias, Alias::new("RELAY").unwrap());
    }

    #[test]
    fn an_alias_of_seven_characters_is_refused() {
        let named = MINIMAL_CONFIG.replace(
            "    hamaddr \"VK3XX\"",
            "    hamaddr \"VK3XX\"\n    alias \"TOOLONG\"",
        );
        let err = Config::parse(&named).expect_err("seven characters is too many");
        assert!(err.to_string().contains("alias"), "{err}");
    }

    const MINIMAL_CONFIG: &str = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;

    const FULL_CONFIG: &str = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    callsign "VK3XX-1"
    modulation "AFSK1200"
    framing "HDLC"
    t1 3000
    t2 1000
    t3 30000
    n2 10
    max-frame-size 256
    window-size 7
    digipeat-aliases "RELAY" "WIDE1-1"
    netrom {
        quality 192
        normalize #true
    }
    arngll {
        ack-timeout 500
        retries 1
        beacon-interval 600
        protocol 90
        network-name "9AM-TALK"
        netid 4919
    }
}

port "uhf" {
    modem "tw"
    channel "70cm"
    callsign "VK3XX-2"
    hamaddr "VK3XX-2"
    modulation "G3RUH9600"
    framing "HDLC"
}

netrom {
    quality 200
    broadcast-interval 3600
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
    route "VK2RZA" port="vhf" quality=200
    route "VK3ABC" port="uhf" quality=150 inp3=#true
    inp3 {
        max-hops 3
        rtt-interval 30
    }
}

rose {
    address "2080931214"
    route "2080" via="VK2RZA" port="vhf"
    route "3020123456" mask=6 via="VK3ABC" port="uhf"
    t1 30
    idle 600
    window 4
}

bridge {
    link "vhf" "uhf"
}
"#;

    // --- Modems ---

    /// A station and two modems with `ports` written where they go.
    fn on_modems(ports: &str) -> String {
        format!(
            r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}
modem "tw" {{
    address url "http://127.0.0.1:50051"
}}
modem "udp" {{
    address url "http://[::1]:50061"
}}
{ports}
"#
        )
    }

    const VHF_ON_TW: &str = r#"
port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;

    #[test]
    fn a_port_is_on_a_channel_of_a_named_modem() {
        let cfg = Config::parse(&on_modems(&format!(
            "{VHF_ON_TW}
port \"axip\" {{
    modem \"udp\"
    channel \"vk2rza\"
    modulation \"AFSK1200\"
    framing \"HDLC\"
}}"
        )))
        .unwrap();
        assert_eq!(
            cfg.modems
                .values()
                .map(|m| (m.name.as_str(), m.address.to_string()))
                .collect::<Vec<_>>(),
            [
                ("tw", "http://127.0.0.1:50051/".to_owned()),
                ("udp", "http://[::1]:50061/".to_owned()),
            ]
        );
        assert_eq!(
            cfg.ports
                .values()
                .map(|p| (p.name.as_str(), p.modem.as_str(), p.channel.as_str()))
                .collect::<Vec<_>>(),
            [("axip", "udp", "vk2rza"), ("vhf", "tw", "2m")]
        );
    }

    #[test]
    fn a_config_without_a_modem_is_refused() {
        let err = Config::parse(
            r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}
port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#,
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "missing required node: modem");
    }

    #[test]
    fn a_port_names_its_modem() {
        let err = Config::parse(&on_modems(
            r#"
port "vhf" {
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#,
        ))
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "missing required field 'modem' in node 'port \"vhf\"'"
        );
    }

    #[test]
    fn a_port_on_a_modem_that_is_not_configured_is_refused() {
        let err = Config::parse(&on_modems(
            r#"
port "vhf" {
    modem "dw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
port "axip" {
    modem "udp"
    channel "vk2rza"
    modulation "AFSK1200"
    framing "HDLC"
}
"#,
        ))
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid value \"dw\" for 'modem' in node 'port \"vhf\"': no such modem; the modems are \"tw\", \"udp\""
        );
    }

    #[test]
    fn a_modem_no_port_uses_is_refused() {
        let err = Config::parse(&on_modems(VHF_ON_TW)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid value \"udp\" for 'name' in node 'modem': no port is on it"
        );
    }

    #[test]
    fn a_modem_named_twice_is_refused() {
        let err = Config::parse(&format!(
            r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}
modem "tw" {{
    address url "http://127.0.0.1:50051"
}}
modem "tw" {{
    address url "http://127.0.0.1:50052"
}}
{VHF_ON_TW}
"#
        ))
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid value \"tw\" for 'name' in node 'modem': duplicate modem name"
        );
    }

    #[test]
    fn a_modem_address_is_a_uri() {
        let err = Config::parse(&format!(
            r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}
modem "tw" {{
    address url "127.0.0.1 50051"
}}
{VHF_ON_TW}
"#
        ))
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid value \"127.0.0.1 50051\" for 'address url' in node 'modem \"tw\"': invalid uri character"
        );
    }

    #[test]
    fn an_address_names_its_kind() {
        let config = |sessions: &str, modem: &str| {
            format!(
                r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    {sessions}
}}
modem "tw" {{
    {modem}
}}
{VHF_ON_TW}
"#
            )
        };
        let tcp = "address tcp \"127.0.0.1\" 50052";
        let url = "address url \"http://127.0.0.1:50051\"";

        let cfg = Config::parse(&config("address tcp \"::1\" 60052", url)).unwrap();
        assert_eq!(
            cfg.sessions,
            crate::listen::Listen::Tcp("[::1]:60052".parse().unwrap())
        );
        assert_eq!(
            cfg.modems["tw"].address,
            ModemAddress::Tcp("http://127.0.0.1:50051".parse().unwrap())
        );
        let cfg = Config::parse(&config(
            "address unix \"/run/ukza/sessions.sock\"",
            "address unix \"/run/timberwolf/modem.sock\"",
        ))
        .unwrap();
        assert_eq!(
            cfg.sessions,
            crate::listen::Listen::Unix("/run/ukza/sessions.sock".into())
        );
        assert_eq!(
            cfg.modems["tw"].address,
            ModemAddress::Unix("/run/timberwolf/modem.sock".into())
        );

        let error = |sessions: &str, modem: &str| {
            Config::parse(&config(sessions, modem))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            error("", url),
            "missing required field 'address' in node 'sessions'"
        );
        assert_eq!(
            error("tcp \"127.0.0.1\" 50052", url),
            "missing required field 'address' in node 'sessions'"
        );
        assert_eq!(
            error(tcp, ""),
            "missing required field 'address' in node 'modem \"tw\"'"
        );
        assert_eq!(
            error("address tpc \"::1\" 60052", url),
            "invalid value \"tpc\" for 'address' in node 'sessions': expected tcp or unix"
        );
        assert_eq!(
            error(tcp, "address \"unix:/run/timberwolf/modem.sock\""),
            "invalid value \"unix:/run/timberwolf/modem.sock\" for 'address' in node 'modem \"tw\"': expected unix or url"
        );
        assert_eq!(
            error(tcp, "address url \"127.0.0.1:50051\""),
            "invalid value \"127.0.0.1:50051\" for 'address url' in node 'modem \"tw\"': expected http://host:port or https://host:port"
        );
        assert_eq!(
            error("address tcp \"engine\" 60052", url),
            "invalid value \"engine\" for 'address tcp' in node 'sessions': expected an IP address"
        );
        assert_eq!(
            error(
                "address tcp \"127.0.0.1\" 50052\n    address unix \"/run/ukza/sessions.sock\"",
                url
            ),
            "invalid value \"unix\" for 'address' in node 'sessions': the session interface is served in one place"
        );
    }

    #[test]
    fn one_port_per_channel_of_a_modem() {
        let err = Config::parse(&on_modems(&format!(
            "{VHF_ON_TW}
port \"axip\" {{
    modem \"udp\"
    channel \"vk2rza\"
    modulation \"AFSK1200\"
    framing \"HDLC\"
}}
port \"vhf-il2p\" {{
    modem \"tw\"
    channel \"2m\"
    modulation \"AFSK1200\"
    framing \"IL2P\"
}}"
        )))
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid value \"2m\" for 'channel' in node 'port \"vhf-il2p\"': already port \"vhf\" on modem \"tw\""
        );
    }

    // --- Minimal config ---

    #[test]
    fn parse_minimal_config() {
        let cfg = Config::parse(MINIMAL_CONFIG).unwrap();

        assert_eq!(cfg.node.callsign, Callsign::try_from("VK3XX").unwrap());
        assert_eq!(
            cfg.node.hamaddr,
            HamAddr::try_from_callsign("VK3XX").unwrap()
        );
        let vhf = cfg.ports.get("vhf").unwrap();
        assert_eq!(vhf.netrom, PortNetrom::default());

        assert_eq!(cfg.ports.len(), 1);
        let vhf = &cfg.ports["vhf"];
        assert_eq!(vhf.name, "vhf");
        assert_eq!(vhf.channel, "2m");
        assert_eq!(vhf.callsign, None);
        assert_eq!(defaults(vhf), (Modulation::Afsk1200, Framing::Hdlc));
        assert_eq!(vhf.ax25, Ax25Params::default());
        assert!(vhf.digipeat_aliases.is_empty());

        assert!(cfg.netrom.is_none());
        assert!(cfg.bridge.is_none());
    }

    // --- Full config ---

    #[test]
    fn a_rose_route_mask_past_the_ten_digits_of_an_address_is_refused() {
        let with = |mask: &str| {
            format!(
                "{MINIMAL_CONFIG}rose {{\n    address \"2080931214\"\n    route \"2080000000\" mask={mask} via=\"VK2RZA\" port=\"vhf\"\n}}\n"
            )
        };
        let routes = |cfg: Config| {
            cfg.rose
                .unwrap()
                .routes
                .into_iter()
                .map(|r| r.mask)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            routes(Config::parse(&with("10")).unwrap()),
            vec![Mask::new(10).unwrap()]
        );
        assert_eq!(
            routes(Config::parse(&with("0")).unwrap()),
            vec![Mask::new(0).unwrap()],
            "a route on no digits takes everything"
        );
        assert_eq!(
            Config::parse(&with("11")).unwrap_err().to_string(),
            "invalid value \"11\" for 'mask' in node 'rose route': 0 to 10 digits",
            "not clamped to ten"
        );
    }

    #[test]
    fn the_rose_channel_limit_is_one_to_the_lci_fields_top() {
        let with = |limit: &str| {
            format!(
                "{MINIMAL_CONFIG}rose {{\n    address \"2080931214\"\n    max-calls {limit}\n}}\n"
            )
        };
        assert_eq!(
            Config::parse(&with("0")).unwrap_err().to_string(),
            "value 0 for 'max-calls' in node 'rose' out of range (1..=4095)"
        );
        assert_eq!(
            Config::parse(&with("4096")).unwrap_err().to_string(),
            "value 4096 for 'max-calls' in node 'rose' out of range (1..=4095)"
        );
        assert!(Config::parse(&with("50")).is_ok());
        assert!(Config::parse(&with("4095")).is_ok());
    }

    #[test]
    fn parse_full_config() {
        let cfg = Config::parse(FULL_CONFIG).unwrap();

        // Node identity.
        assert_eq!(cfg.node.callsign, Callsign::try_from("VK3XX").unwrap());
        assert_eq!(
            cfg.node.hamaddr,
            HamAddr::try_from_callsign("VK3XX").unwrap()
        );

        // Ports.
        assert_eq!(cfg.ports.len(), 2);

        let vhf = &cfg.ports["vhf"];
        assert_eq!(vhf.name, "vhf");
        assert_eq!(vhf.channel, "2m");
        assert_eq!(
            vhf.callsign,
            Some(station::Id::try_from("VK3XX-1").unwrap())
        );
        assert_eq!(defaults(vhf), (Modulation::Afsk1200, Framing::Hdlc));
        assert_eq!(vhf.ax25.t1, Duration::from_millis(3000));
        assert_eq!(vhf.ax25.t2, Duration::from_millis(1000));
        assert_eq!(vhf.ax25.t3, Duration::from_millis(30000));
        assert_eq!(vhf.ax25.n2, 10);
        assert_eq!(vhf.ax25.max_frame_size, 256);
        assert_eq!(vhf.ax25.window_size, 7);
        assert_eq!(
            vhf.digipeat_aliases,
            vec![
                station::Id::try_from("RELAY").unwrap(),
                station::Id::try_from("WIDE1-1").unwrap(),
            ]
        );

        let uhf = &cfg.ports["uhf"];
        assert_eq!(uhf.name, "uhf");
        assert_eq!(uhf.channel, "70cm");
        assert_eq!(
            uhf.callsign,
            Some(station::Id::try_from("VK3XX-2").unwrap())
        );
        assert_eq!(defaults(uhf), (Modulation::G3ruh9600, Framing::Hdlc));
        // UHF port uses defaults for AX.25 params.
        assert_eq!(uhf.ax25, Ax25Params::default());
        assert!(uhf.digipeat_aliases.is_empty());

        // NET/ROM.
        let netrom = cfg.netrom.as_ref().unwrap();
        assert_eq!(netrom.callsign, None, "the node's own, unless said");
        assert_eq!(netrom.quality, Quality::new(200).unwrap());
        assert_eq!(netrom.broadcast_interval, Duration::from_secs(3600));
        assert_eq!(netrom.ttl, 7);
        assert_eq!(netrom.min_quality, 10);
        assert_eq!(netrom.max_destinations, 200);
        assert_eq!(netrom.obsolescence_init, 6);
        assert_eq!(netrom.window, Window::new(4).unwrap());
        assert_eq!(netrom.paclen, 236);
        assert_eq!(netrom.n2, 5);
        assert_eq!(netrom.ack_delay, Duration::from_millis(1000));
        assert_eq!(
            netrom.routes,
            vec![
                StaticRoute {
                    neighbor: station::Id::try_from("VK2RZA").unwrap(),
                    port: port::num(1),
                    quality: Quality::new(200).unwrap(),
                    inp3: false,
                },
                StaticRoute {
                    neighbor: station::Id::try_from("VK3ABC").unwrap(),
                    port: port::num(2),
                    quality: Quality::new(150).unwrap(),
                    inp3: true,
                },
            ]
        );
        assert_eq!(
            netrom.inp3,
            Some(Inp3Config {
                max_hops: 3,
                rtt_interval: Duration::from_secs(30),
                ..Inp3Config::default()
            })
        );
        assert_eq!(
            vhf.netrom,
            PortNetrom {
                enabled: true,
                quality: Quality::new(192),
                normalize: true,
            }
        );
        assert_eq!(uhf.netrom, PortNetrom::default());
        assert_eq!(
            vhf.arngll,
            PortArngll {
                ack_timeout: Duration::from_millis(500),
                retries: 1,
                beacon_interval: Some(Duration::from_secs(600)),
                protocol: 90,
                network_name: Some("9AM-TALK".into()),
                netid: Some(0x1337),
                security: None,
            }
        );
        assert_eq!(uhf.arngll, PortArngll::default());
        assert_eq!(vhf.hamaddr, None);
        assert_eq!(
            uhf.hamaddr,
            Some(HamAddr::try_from_callsign("VK3XX-2").unwrap())
        );

        // ROSE.
        let rose = cfg.rose.as_ref().unwrap();
        assert_eq!(rose.address, RoseAddress::parse_str("2080931214").unwrap());
        assert_eq!(defaults(vhf), (Modulation::Afsk1200, Framing::Hdlc));
        assert_eq!(vhf.ax25.t1, Duration::from_millis(3000));
        assert_eq!(vhf.ax25.t2, Duration::from_millis(1000));
        assert_eq!(vhf.ax25.t3, Duration::from_millis(30000));
        assert_eq!(vhf.ax25.n2, 10);
        assert_eq!(vhf.ax25.max_frame_size, 256);
        assert_eq!(vhf.ax25.window_size, 7);
        assert_eq!(
            vhf.digipeat_aliases,
            vec![
                station::Id::try_from("RELAY").unwrap(),
                station::Id::try_from("WIDE1-1").unwrap(),
            ]
        );

        let uhf = &cfg.ports["uhf"];
        assert_eq!(uhf.name, "uhf");
        assert_eq!(uhf.channel, "70cm");
        assert_eq!(
            uhf.callsign,
            Some(station::Id::try_from("VK3XX-2").unwrap())
        );
        assert_eq!(defaults(uhf), (Modulation::G3ruh9600, Framing::Hdlc));
        // UHF port uses defaults for AX.25 params.
        assert_eq!(uhf.ax25, Ax25Params::default());
        assert!(uhf.digipeat_aliases.is_empty());

        // NET/ROM.
        let netrom = cfg.netrom.as_ref().unwrap();
        assert_eq!(netrom.callsign, None, "the node's own, unless said");
        assert_eq!(netrom.quality, Quality::new(200).unwrap());
        assert_eq!(netrom.broadcast_interval, Duration::from_secs(3600));
        assert_eq!(netrom.ttl, 7);
        assert_eq!(netrom.min_quality, 10);
        assert_eq!(netrom.max_destinations, 200);
        assert_eq!(netrom.obsolescence_init, 6);
        assert_eq!(netrom.window, Window::new(4).unwrap());
        assert_eq!(netrom.paclen, 236);
        assert_eq!(netrom.n2, 5);
        assert_eq!(netrom.ack_delay, Duration::from_millis(1000));
        assert_eq!(
            netrom.routes,
            vec![
                StaticRoute {
                    neighbor: station::Id::try_from("VK2RZA").unwrap(),
                    port: port::num(1),
                    quality: Quality::new(200).unwrap(),
                    inp3: false,
                },
                StaticRoute {
                    neighbor: station::Id::try_from("VK3ABC").unwrap(),
                    port: port::num(2),
                    quality: Quality::new(150).unwrap(),
                    inp3: true,
                },
            ]
        );
        assert_eq!(
            netrom.inp3,
            Some(Inp3Config {
                max_hops: 3,
                rtt_interval: Duration::from_secs(30),
                ..Inp3Config::default()
            })
        );
        assert_eq!(
            vhf.netrom,
            PortNetrom {
                enabled: true,
                quality: Quality::new(192),
                normalize: true,
            }
        );
        assert_eq!(uhf.netrom, PortNetrom::default());
        assert_eq!(
            vhf.arngll,
            PortArngll {
                ack_timeout: Duration::from_millis(500),
                retries: 1,
                beacon_interval: Some(Duration::from_secs(600)),
                protocol: 90,
                network_name: Some("9AM-TALK".into()),
                netid: Some(0x1337),
                security: None,
            }
        );
        assert_eq!(uhf.arngll, PortArngll::default());
        assert_eq!(vhf.hamaddr, None);
        assert_eq!(
            uhf.hamaddr,
            Some(HamAddr::try_from_callsign("VK3XX-2").unwrap())
        );

        // ROSE.
        let rose = cfg.rose.as_ref().unwrap();
        assert_eq!(rose.address, RoseAddress::parse_str("2080931214").unwrap());
        assert_eq!(
            rose.routes,
            vec![
                RoseRoute {
                    prefix: RoseAddress::parse_str("2080000000").unwrap(),
                    mask: Mask::new(4).unwrap(),
                    neighbour: station::Id::try_from("VK2RZA").unwrap(),
                    port: port::num(1),
                },
                RoseRoute {
                    prefix: RoseAddress::parse_str("3020123456").unwrap(),
                    mask: Mask::new(6).unwrap(),
                    neighbour: station::Id::try_from("VK3ABC").unwrap(),
                    port: port::num(2),
                },
            ]
        );
        assert_eq!(
            rose.params,
            protocol::rose::state::Params {
                t1: Duration::from_secs(30),
                idle: Some(Duration::from_secs(600)),
                window: protocol::rose::state::Window::new(4).unwrap(),
                ..protocol::rose::state::Params::default()
            }
        );

        // Bridge.
        let bridge = cfg.bridge.as_ref().unwrap();
        assert_eq!(bridge.links, vec![("vhf".into(), "uhf".into())]);
    }

    // --- Error: missing node callsign ---

    #[test]
    fn error_missing_node_callsign() {
        let input = r#"
node {
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
        let err = Config::parse(input).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("callsign"),
            "error should mention callsign: {msg}"
        );
    }

    // --- Error: unknown modulation ---

    #[test]
    fn error_unknown_modulation() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "FOOBAR"
    framing "HDLC"
}
"#;
        let err = Config::parse(input).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("FOOBAR") && msg.contains("modulation"),
            "error should mention the bad value: {msg}"
        );
    }

    // --- Error: invalid callsign ---

    #[test]
    fn error_invalid_callsign() {
        let input = r#"
node {
    callsign "toolongcallsign"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
        let err = Config::parse(input).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("callsign"),
            "error should mention callsign: {msg}"
        );
    }

    // --- Default AX.25 params ---

    #[test]
    fn ax25_params_default_values() {
        let params = Ax25Params::default();
        assert_eq!(params.t1, Duration::from_millis(3000));
        assert_eq!(params.t2, Duration::from_millis(1000));
        assert_eq!(params.t3, Duration::from_secs(30));
        assert_eq!(params.n2, 10);
        assert_eq!(params.max_frame_size, 256);
        assert_eq!(params.window_size, 7);
    }

    // --- Modulation FromStr ---

    #[test]
    fn modulation_from_str_valid() {
        assert_eq!("AFSK1200".parse::<Modulation>(), Ok(Modulation::Afsk1200));
        assert_eq!("G3RUH9600".parse::<Modulation>(), Ok(Modulation::G3ruh9600));
        assert_eq!("QPSK".parse::<Modulation>(), Ok(Modulation::Qpsk));
        assert_eq!("OQPSK".parse::<Modulation>(), Ok(Modulation::Oqpsk));
    }

    #[test]
    fn modulation_from_str_invalid() {
        assert!("UNKNOWN".parse::<Modulation>().is_err());
    }

    // --- Framing FromStr ---

    #[test]
    fn framing_from_str_valid() {
        assert_eq!("HDLC".parse::<Framing>(), Ok(Framing::Hdlc));
        assert_eq!("FX25".parse::<Framing>(), Ok(Framing::Fx25));
        assert_eq!("IL2P".parse::<Framing>(), Ok(Framing::Il2p));
        assert_eq!("IEEE802154".parse::<Framing>(), Ok(Framing::Ieee802154));
    }

    #[test]
    fn framing_from_str_invalid() {
        assert!("UNKNOWN".parse::<Framing>().is_err());
    }

    // --- Error: missing node block entirely ---

    #[test]
    fn error_missing_node_block() {
        let input = r#"
modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
        let err = Config::parse(input).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("node"), "error should mention node: {msg}");
    }

    // --- Error: duplicate port names ---

    #[test]
    fn a_port_is_numbered_by_where_it_stands() {
        let config = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "uhf" {
    modem "tw"
    channel "70cm"
    modulation "G3RUH9600"
    framing "HDLC"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
        let cfg = Config::parse(config).unwrap();
        assert_eq!(cfg.ports["uhf"].number, port::num(1), "written first");
        assert_eq!(cfg.ports["vhf"].number, port::num(2), "written second");
    }

    #[test]
    fn ports_are_numbered_in_the_order_they_are_written() {
        let config = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

port "uhf" {
    modem "tw"
    channel "70cm"
    modulation "G3RUH9600"
    framing "HDLC"
}
"#;
        let cfg = Config::parse(config).unwrap();
        assert_eq!(
            cfg.ports["vhf"].number,
            port::num(1),
            "the first written is port 1"
        );
        assert_eq!(
            cfg.ports["uhf"].number,
            port::num(2),
            "the second is port 2"
        );
    }

    #[test]
    fn error_duplicate_port_name() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

port "vhf" {
    modem "tw"
    channel "70cm"
    modulation "G3RUH9600"
    framing "HDLC"
}
"#;
        let err = Config::parse(input).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("duplicate") && msg.contains("vhf"),
            "error should mention duplicate port name: {msg}"
        );
    }

    // --- Error: bridge self-link ---

    #[test]
    fn error_bridge_self_link() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

bridge {
    link "vhf" "vhf"
}
"#;
        let err = Config::parse(input).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("itself"),
            "error should mention self-link: {msg}"
        );
    }

    // --- Error: bridge references nonexistent port ---

    #[test]
    fn error_bridge_unknown_port() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

bridge {
    link "vhf" "uhf"
}
"#;
        let err = Config::parse(input).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("does not exist") && msg.contains("uhf"),
            "error should mention unknown port: {msg}"
        );
    }

    // --- Multi-modulation/framing ---

    #[test]
    fn parse_multi_framing() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC" "FX25" "IL2P"
}
"#;
        let cfg = Config::parse(input).unwrap();
        let vhf = &cfg.ports["vhf"];
        assert_eq!(
            vhf.medium,
            Medium::Radio {
                modulations: vec![Modulation::Afsk1200],
                framings: vec![Framing::Hdlc, Framing::Fx25, Framing::Il2p],
                // Default is first listed.
                default_modulation: Modulation::Afsk1200,
                default_framing: Framing::Hdlc,
            }
        );
    }

    #[test]
    fn parse_multi_modulation() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200" "G3RUH9600"
    framing "HDLC"
}
"#;
        let cfg = Config::parse(input).unwrap();
        let vhf = &cfg.ports["vhf"];
        assert_eq!(
            vhf.medium,
            Medium::Radio {
                modulations: vec![Modulation::Afsk1200, Modulation::G3ruh9600],
                framings: vec![Framing::Hdlc],
                default_modulation: Modulation::Afsk1200,
                default_framing: Framing::Hdlc,
            }
        );
    }

    #[test]
    fn parse_explicit_defaults() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200" "G3RUH9600"
    framing "HDLC" "FX25"
    default-modulation "G3RUH9600"
    default-framing "FX25"
}
"#;
        let cfg = Config::parse(input).unwrap();
        let vhf = &cfg.ports["vhf"];
        assert_eq!(defaults(vhf), (Modulation::G3ruh9600, Framing::Fx25));
    }

    #[test]
    fn error_default_not_in_supported_list() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
    default-modulation "G3RUH9600"
}
"#;
        let err = Config::parse(input).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("not in supported"),
            "error should reject default not in list: {msg}"
        );
    }

    // --- AX.25 param validation ---

    /// Build a minimal config with a single port and custom AX.25 overrides.
    /// A radio port's default modulation and framing.
    fn defaults(port: &PortConfig) -> (Modulation, Framing) {
        let Medium::Radio {
            default_modulation,
            default_framing,
            ..
        } = port.medium
        else {
            panic!("{} is not a radio port", port.name);
        };
        (default_modulation, default_framing)
    }

    fn config_with_ax25(overrides: &str) -> String {
        format!(
            r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}

modem "tw" {{
    address url "http://127.0.0.1:50051"
}}

port "vhf" {{
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
    {overrides}
}}
"#
        )
    }

    #[test]
    fn error_window_size_zero() {
        let err = Config::parse(&config_with_ax25("window-size 0")).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("window-size"),
            "error should mention field: {msg}"
        );
    }

    #[test]
    fn error_window_size_exceeds_mod8() {
        let err = Config::parse(&config_with_ax25("window-size 8")).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("window-size"),
            "error should mention field: {msg}"
        );
    }

    #[test]
    fn error_n2_zero() {
        let err = Config::parse(&config_with_ax25("n2 0")).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("n2"), "error should mention field: {msg}");
    }

    #[test]
    fn the_netrom_node_may_answer_on_a_callsign_of_its_own() {
        // A far end decides what an arriving link is for by the
        // callsign that sent it, so a node that is also to be reached
        // as a plain station keeps the two apart.  The callsign must
        // be one a port answers on, here the second port's own.
        let input = r#"
node {
    callsign "N7LEM"
    hamaddr "N7LEM"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

port "uhf" {
    callsign "N7LEM-7"
    modem "tw"
    channel "70cm"
    modulation "AFSK1200"
    framing "HDLC"
}

netrom {
    callsign "N7LEM-7"
    quality 200
    broadcast-interval 3600
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
}
"#;
        let cfg = Config::parse(input).unwrap();
        assert_eq!(
            cfg.netrom.as_ref().unwrap().callsign,
            Some(station::Id::try_from("N7LEM-7").unwrap())
        );
    }

    #[test]
    fn a_netrom_callsign_no_port_answers_on_is_refused() {
        // Advertised to the network and unreachable is worse than
        // refused at start.
        let input = r#"
node {
    callsign "N7LEM"
    hamaddr "N7LEM"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

netrom {
    callsign "VK2DOT-3"
    quality 200
    broadcast-interval 3600
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
}
"#;
        let err = Config::parse(input).expect_err("no port answers on VK2DOT-3");
        let said = err.to_string();
        assert!(said.contains("VK2DOT-3"), "{said}");
        assert!(said.contains("no port answers on it"), "{said}");
        assert!(
            said.contains("N7LEM"),
            "it says what they do answer on: {said}"
        );
    }

    #[test]
    fn error_max_frame_size_zero() {
        let err = Config::parse(&config_with_ax25("max-frame-size 0")).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("max-frame-size"),
            "error should mention field: {msg}"
        );
    }

    #[test]
    fn error_t1_zero() {
        let err = Config::parse(&config_with_ax25("t1 0")).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("t1"), "error should mention field: {msg}");
    }

    #[test]
    fn error_t2_not_less_than_t1() {
        // t2 must be strictly less than t1.
        let err = Config::parse(&config_with_ax25("t1 1000\nt2 1000")).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("t2"), "error should mention t2: {msg}");
    }

    #[test]
    fn valid_ax25_boundary_values() {
        // window-size=1, n2=1, max-frame-size=1, t1=1, t2 < t1 (defaults)
        let cfg =
            Config::parse(&config_with_ax25("window-size 1\nn2 1\nmax-frame-size 1")).unwrap();
        assert_eq!(cfg.ports["vhf"].ax25.window_size, 1);
        assert_eq!(cfg.ports["vhf"].ax25.n2, 1);
        assert_eq!(cfg.ports["vhf"].ax25.max_frame_size, 1);
    }

    #[test]
    fn valid_ax25_max_window() {
        // window-size=7 is the Mod8 maximum.
        let cfg = Config::parse(&config_with_ax25("window-size 7")).unwrap();
        assert_eq!(cfg.ports["vhf"].ax25.window_size, 7);
    }
    #[test]
    fn a_port_says_whether_it_is_a_dama_slave() {
        let cfg = Config::parse(&config_with_ax25("dama-slave #true")).unwrap();
        assert!(cfg.ports["vhf"].ax25.dama_slave);
        let cfg = Config::parse(&config_with_ax25("")).unwrap();
        assert!(
            !cfg.ports["vhf"].ax25.dama_slave,
            "a channel with no master"
        );
    }

    #[test]
    fn a_port_says_how_long_its_medium_may_hold_a_copy_of_a_frame() {
        let cfg = Config::parse(&config_with_ax25("frame-lifetime 250")).unwrap();
        assert_eq!(
            cfg.ports["vhf"].ax25.frame_lifetime,
            Some(Duration::from_millis(250))
        );
        let cfg = Config::parse(&config_with_ax25("")).unwrap();
        assert_eq!(
            cfg.ports["vhf"].ax25.frame_lifetime, None,
            "a radio does not hold copies"
        );
        let err = Config::parse(&config_with_ax25("frame-lifetime 0")).unwrap_err();
        assert!(err.to_string().contains("frame-lifetime"), "{err}");
    }

    fn port_with(body: &str) -> String {
        format!(
            r#"
node {{
    callsign "VK3XX"
    hamaddr "VK3XX"
}}
sessions {{
    address tcp "127.0.0.1" 50052
}}

modem "udp" {{
    address url "http://127.0.0.1:50051"
}}

port "axip" {{
    modem "udp"
    channel "vk2rza"
    {body}
}}
"#
        )
    }

    #[test]
    fn a_port_on_a_wire_has_a_rate_and_nothing_modulated() {
        let cfg = Config::parse(&port_with("rate 64000")).unwrap();
        assert_eq!(
            cfg.ports["axip"].medium,
            Medium::Wire {
                rate: NonZeroU32::new(64000).unwrap()
            }
        );
        let err = Config::parse(&port_with("rate 0")).unwrap_err();
        assert!(err.to_string().contains("rate"), "{err}");
    }

    #[test]
    fn a_port_is_a_radio_or_a_wire_and_says_which() {
        let both = port_with("rate 64000\n    modulation \"AFSK1200\"\n    framing \"HDLC\"");
        let err = Config::parse(&both).unwrap_err();
        assert!(err.to_string().contains("rate"), "{err}");
        let neither = Config::parse(&port_with("")).unwrap_err();
        assert!(neither.to_string().contains("modulation"), "{neither}");
    }

    #[test]
    fn a_ports_arngll_security_names_its_keys_counter_and_mic() {
        let input = port_with(
            r#"modulation "AFSK1200"
    framing "HDLC"
    arngll {
        security {
            mic 12
            counter-file "/var/lib/ukza/axip.counter"
            key peer="N7LEM" "000102030405060708090a0b0c0d0e0f"
            key index=1 "ffeeddccbbaa99887766554433221100"
            send-index 1
        }
    }"#,
        );
        let cfg = Config::parse(&input).unwrap();
        let key = |octets: [u8; 16]| protocol::arngll::security::Key::new(octets);
        assert_eq!(
            cfg.ports["axip"].arngll.security,
            Some(ArngllSecurity {
                mic: protocol::arngll::MicLen::Octets12,
                counter_file: "/var/lib/ukza/axip.counter".into(),
                pair_keys: [(
                    HamAddr::try_from_callsign("N7LEM").unwrap(),
                    key([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]),
                )]
                .into(),
                index_keys: [(
                    1,
                    key([
                        0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44,
                        0x33, 0x22, 0x11, 0x00,
                    ]),
                )]
                .into(),
                send_key: Some((
                    1,
                    key([
                        0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44,
                        0x33, 0x22, 0x11, 0x00,
                    ]),
                )),
            })
        );
    }

    #[test]
    fn arngll_security_without_a_counter_file_or_with_a_bad_key_is_refused() {
        let with = |body: &str| {
            Config::parse(&port_with(&format!(
                "modulation \"AFSK1200\"\n    framing \"HDLC\"\n    arngll {{ security {{ {body} }} }}"
            )))
        };
        let missing = with(r#"key index=1 "000102030405060708090a0b0c0d0e0f""#).unwrap_err();
        assert!(missing.to_string().contains("counter-file"), "{missing}");
        let short = with(r#"counter-file "c"; key index=1 "0001""#).unwrap_err();
        assert!(
            short.to_string().contains("32 hexadecimal digits"),
            "{short}"
        );
        let unnamed = with(r#"counter-file "c"; send-index 3"#).unwrap_err();
        assert!(unnamed.to_string().contains("send-index"), "{unnamed}");
    }

    // --- Telemetry config ---

    #[test]
    fn telemetry_defaults_off() {
        let cfg = Config::parse(MINIMAL_CONFIG).unwrap();
        assert!(!cfg.node.telemetry);
    }

    #[test]
    fn telemetry_enabled() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
    telemetry #true
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
        let cfg = Config::parse(input).unwrap();
        assert!(cfg.node.telemetry);
    }

    // --- max-links config ---

    #[test]
    fn max_links_defaults_to_1024() {
        let cfg = Config::parse(MINIMAL_CONFIG).unwrap();
        assert_eq!(cfg.node.max_links, 1024);
    }

    #[test]
    fn max_links_explicit() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
    max-links 256
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}
"#;
        let cfg = Config::parse(input).unwrap();
        assert_eq!(cfg.node.max_links, 256);
    }

    // --- Peer overrides ---

    #[test]
    fn peers_default_empty() {
        let cfg = Config::parse(MINIMAL_CONFIG).unwrap();
        assert!(cfg.peers.is_empty());
    }

    #[test]
    fn peers_parsed() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

peers {
    N7LEM "v20"
    NJ7P "v20+"
    "VK2DOT-3" "v22"
}
"#;
        let cfg = Config::parse(input).unwrap();
        use protocol::ax25::Version;
        assert_eq!(
            cfg.peers[&station::Id::try_from("N7LEM").unwrap()],
            Version::V20
        );
        assert_eq!(
            cfg.peers[&station::Id::try_from("NJ7P").unwrap()],
            Version::V20Plus
        );
        // The quoted form the doc shows, which a callsign with an SSID
        // wants: the name is what is inside the quotes.
        assert_eq!(
            cfg.peers[&station::Id::try_from("VK2DOT-3").unwrap()],
            Version::V22
        );
    }

    // --- Zero-port config ---

    #[test]
    fn zero_ports_rejected() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}
modem "tw" {
    address url "http://127.0.0.1:50051"
}
"#;
        let err = Config::parse(input).unwrap_err();
        assert_eq!(err.to_string(), "missing required node: port");
    }

    #[test]
    fn peers_invalid_mode() {
        let input = r#"
node {
    callsign "VK3XX"
    hamaddr "VK3XX"
}
sessions {
    address tcp "127.0.0.1" 50052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

peers {
    N7LEM "bogus"
}
"#;
        let err = Config::parse(input).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("v20, v20+, v22, or auto"),
            "error should list valid modes: {msg}"
        );
    }
}
