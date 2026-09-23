//! KDL configuration parsing.
//!
//! Parse, don't validate: callsigns become `Callsign`, hamaddrs become
//! `HamAddr`, port names are validated, modulation/framing strings map
//! to enums.

use std::collections::BTreeMap;
use std::fmt;
use std::num::{NonZeroU8, NonZeroU16, NonZeroU32};
use std::time::Duration;

use protocol::Callsign;
use protocol::ax25::Modulus;
use protocol::ax25::state::WindowSize;
use protocol::hamaddr::HamAddr;
use protocol::netrom::routing::{Alias, Quality};
use protocol::netrom::transport::Window;
use protocol::rose::address::RoseAddress;
use protocol::rose::neighbor::MaxCalls;
use protocol::rose::route::Mask;
use protocol::station;

use crate::port;

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Error returned when configuration cannot be parsed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConfigError {
    /// The KDL text could not be parsed.
    #[error("KDL parse error: {0}")]
    Kdl(#[from] kdl::KdlError),
    /// A required node is missing from the document.
    #[error("missing required node: {0}")]
    MissingNode(&'static str),
    /// A required field is missing from a node.
    #[error("missing required field '{field}' in node '{node}'")]
    MissingField { node: String, field: &'static str },
    /// A field's value has the wrong type (expected a string, got integer, etc.).
    #[error("field '{field}' in node '{node}' must be {expected}")]
    WrongType {
        node: String,
        field: &'static str,
        expected: &'static str,
    },
    /// A string field value is not valid for the domain type.
    #[error("invalid value \"{value}\" for '{field}' in node '{node}': {reason}")]
    InvalidValue {
        node: String,
        field: &'static str,
        value: String,
        reason: String,
    },
    /// An integer field value is out of range.
    #[error("value {value} for '{field}' in node '{node}' out of range ({range})")]
    OutOfRange {
        node: String,
        field: &'static str,
        value: i128,
        range: &'static str,
    },
}

// ---------------------------------------------------------------------------
// Modulation
// ---------------------------------------------------------------------------

/// RF modulation type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumString, strum::Display)]
#[strum(serialize_all = "UPPERCASE")]
pub(crate) enum Modulation {
    Afsk1200,
    G3ruh9600,
    Qpsk,
    Oqpsk,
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

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

/// Link-layer framing type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumString, strum::Display)]
#[strum(serialize_all = "UPPERCASE")]
pub(crate) enum Framing {
    Hdlc,
    #[strum(to_string = "FX25", serialize = "FX.25")]
    Fx25,
    Il2p,
    #[strum(to_string = "IEEE802154", serialize = "IEEE802.15.4")]
    Ieee802154,
}

// ---------------------------------------------------------------------------
// Ax25Params
// ---------------------------------------------------------------------------

/// AX.25 v2.0 link-layer parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ax25Params {
    /// The link parameters proper: timers, counts, window and frame
    /// size, as the port hands them to every link it starts.
    pub(crate) link: protocol::ax25::state::Configured,
    /// Kill timer: a link idle this long with no user data is
    /// disconnected; none, never.
    pub(crate) kill_timeout: Option<Duration>,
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

/// The window a link starts at unless the port says otherwise: all
/// modulo 8 allows.
const DEFAULT_WINDOW_SIZE: WindowSize = match WindowSize::new(7, Modulus::Mod8) {
    Some(window) => window,
    None => panic!("seven is a window at modulo 8"),
};

impl Default for Ax25Params {
    /// What a port runs its links with when the file says nothing: the
    /// v2.0 values, but a full window and LinBPQ's T2 and T3.
    fn default() -> Self {
        Self {
            link: protocol::ax25::state::Configured {
                window_size: DEFAULT_WINDOW_SIZE,
                t2: Duration::from_millis(1000),
                t3: Duration::from_secs(30),
                ..Default::default()
            },
            kill_timeout: Some(Duration::from_secs(600)),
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

crate::port::shared_name!(
    ModemName,
    "A modem's name, as the operator gave it: what a port names to say which modem it is on."
);
crate::port::shared_name!(
    ChannelName,
    "A channel's name on its modem, as the operator and the modem both call it."
);

impl ChannelName {
    /// The name as a metrics label carries it.
    pub(crate) fn shared(&self) -> std::sync::Arc<str> {
        std::sync::Arc::clone(&self.0)
    }
}

/// A modem: a service speaking `modem.proto` at an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModemConfig {
    pub(crate) name: ModemName,
    pub(crate) address: ModemAddress,
}

/// What a port's frames go over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Medium {
    /// A radio: how the port transmits.  It hears every way its modem
    /// does, and answers a station the way that station was heard.
    Radio {
        modulation: Modulation,
        framing: Framing,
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
            Self::Radio { modulation, .. } => modulation.baud_rate(),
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
    pub(crate) modem: ModemName,
    /// The channel of that modem.
    pub(crate) channel: ChannelName,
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
    /// Whether NODES broadcasts go out on this port and neighbors are
    /// learned on it.  Default true where the node does NET/ROM.
    pub(crate) enabled: bool,
    /// What a neighbor first heard on this port is worth; the node's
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

/// A configured neighbor: `route "CALL" port=N quality=Q` in the
/// `netrom` block.  Locked: never aged out, derated, or replaced.
/// With `inp3=#true`, an INP3 neighbor: its link is placed at start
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
    /// Between RTT measurements of a neighbor.  Default 240 s.
    pub(crate) rtt_interval: Duration,
    /// How long a reflection is waited for.  Default 60 s.
    pub(crate) rtt_timeout: Duration,
    /// Unanswered measurements before a neighbor is lost.  Default 2.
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

/// How much information a NET/ROM frame holds unless the config
/// says: what LinBPQ and the TNCs before it settled on.
const DEFAULT_PACLEN: NonZeroU16 = NonZeroU16::new(236).unwrap();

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
    /// What a neighbor first heard is worth, on a port that does not
    /// say otherwise.
    pub(crate) quality: Quality,
    /// NODES broadcast interval (config value is in seconds, not ms like AX.25 timers).
    pub(crate) broadcast_interval: Duration,
    pub(crate) ttl: u8,
    pub(crate) min_quality: u8,
    pub(crate) max_destinations: NonZeroU16,
    pub(crate) obsolescence_init: u8,
    /// The window proposed for a circuit, and the most accepted.
    pub(crate) window: Window,
    /// The most information in one circuit frame.  Default 236.
    pub(crate) paclen: NonZeroU16,
    /// T1 expiries before a circuit is given up.  Default 5.
    pub(crate) n2: u8,
    /// How long a circuit's acknowledgment waits for a frame to ride
    /// on.  Default 1000 ms.
    pub(crate) ack_delay: Duration,
    /// Configured neighbors.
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
    /// How many calls a neighbor link holds at once.
    pub(crate) max_calls: MaxCalls,
}

/// A static ROSE route: addresses whose first `mask` digits are the
/// prefix's are reached through `neighbor` on `port`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoseRoute {
    pub(crate) prefix: RoseAddress,
    pub(crate) mask: Mask,
    pub(crate) neighbor: station::Id,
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
                    id: route.neighbor,
                    port: route.port,
                },
            );
        }
        routes
    }
}

/// Top-level daemon configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) node: NodeConfig,
    /// Where the session interface is served.
    pub(crate) sessions: ukza::listen::Listen,
    pub(crate) modems: BTreeMap<String, ModemConfig>,
    pub(crate) ports: BTreeMap<String, PortConfig>,
    pub(crate) netrom: Option<NetromConfig>,
    pub(crate) rose: Option<RoseConfig>,
    /// The MQTT broker the monitor publishes to, when there is one.
    pub(crate) mqtt: Option<MqttConfig>,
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

/// The children block a `label` node must have.
fn children<'a>(node: &'a kdl::KdlNode, label: &str) -> Result<&'a kdl::KdlDocument, ConfigError> {
    node.children().ok_or_else(|| ConfigError::MissingField {
        node: label.to_owned(),
        field: "children block",
    })
}

/// A node's first positional argument as a string, which `label`
/// requires as `field`.
fn first_str<'a>(
    node: &'a kdl::KdlNode,
    label: &str,
    field: &'static str,
) -> Result<&'a str, ConfigError> {
    node.get(0)
        .and_then(|v| v.as_string())
        .ok_or_else(|| ConfigError::MissingField {
            node: label.to_owned(),
            field,
        })
}

/// A child node's first argument as a bool, when the child is there;
/// one there with anything else is refused.
fn opt_bool(
    doc: &kdl::KdlDocument,
    label: &str,
    field: &'static str,
) -> Result<Option<bool>, ConfigError> {
    let Some(node) = doc.get(field) else {
        return Ok(None);
    };
    node.get(0)
        .and_then(kdl::KdlValue::as_bool)
        .map(Some)
        .ok_or_else(|| ConfigError::InvalidValue {
            node: label.to_owned(),
            field,
            value: node.to_string(),
            reason: "expected #true or #false".into(),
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
        .and_then(kdl::KdlValue::as_integer)
        .ok_or_else(|| ConfigError::WrongType {
            node: parent.to_owned(),
            field,
            expected: "an integer",
        })
}

/// A port's kill timer: seconds, or `#null`, or no argument at all
/// for a link that is never reaped for being idle.  `0` is the
/// wire spelling of none, kept for the operators who wrote it.
fn kill_timeout(node: &kdl::KdlNode, parent: &str) -> Result<Option<Duration>, ConfigError> {
    let Some(value) = node.get(0) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let timeout = duration(value, parent, "kill-timeout", Bare::Seconds)?;
    Ok((!timeout.is_zero()).then_some(timeout))
}

/// Get an optional integer from a child node of `doc`.
fn opt_int(doc: &kdl::KdlDocument, field: &str) -> Option<i128> {
    doc.get(field)
        .and_then(|n| n.get(0))
        .and_then(kdl::KdlValue::as_integer)
}

/// `value` as what `convert` makes of it, or the field's out-of-range
/// error naming `range`: every bounded number the file holds is read
/// through here.
fn bounded<T>(
    value: i128,
    parent: &str,
    field: &'static str,
    range: &'static str,
    convert: impl FnOnce(i128) -> Option<T>,
) -> Result<T, ConfigError> {
    convert(value).ok_or(ConfigError::OutOfRange {
        node: parent.to_owned(),
        field,
        value,
        range,
    })
}

/// A NET/ROM quality: 1 to 255.
fn to_quality(value: i128, parent: &str, field: &'static str) -> Result<Quality, ConfigError> {
    bounded(value, parent, field, "1..=255", |v| {
        u8::try_from(v).ok().and_then(Quality::new)
    })
}

fn to_u8(value: i128, parent: &str, field: &'static str) -> Result<u8, ConfigError> {
    bounded(value, parent, field, "0..=255", |v| u8::try_from(v).ok())
}

/// A u16 that is not zero.
fn to_nonzero_u16(
    value: i128,
    parent: &str,
    field: &'static str,
) -> Result<NonZeroU16, ConfigError> {
    bounded(value, parent, field, "1..=65535", |v| {
        u16::try_from(v).ok().and_then(NonZeroU16::new)
    })
}

fn to_u16(value: i128, parent: &str, field: &'static str) -> Result<u16, ConfigError> {
    bounded(value, parent, field, "0..=65535", |v| u16::try_from(v).ok())
}

fn to_usize(value: i128, parent: &str, field: &'static str) -> Result<usize, ConfigError> {
    bounded(value, parent, field, "0..=usize::MAX", |v| {
        usize::try_from(v).ok()
    })
}

/// What a bare integer counts, for a key that has always been one.
#[derive(Debug, Clone, Copy)]
enum Bare {
    Seconds,
    Milliseconds,
}

/// A duration a key names: a bare integer in the unit the key has
/// always counted in, or a string with units as jiff reads them,
/// `"10m"`, `"1h30m"`, `"90s"`, `"250ms"`.
fn duration(
    value: &kdl::KdlValue,
    parent: &str,
    field: &'static str,
    bare: Bare,
) -> Result<Duration, ConfigError> {
    if let Some(n) = value.as_integer() {
        let (range, count): (&'static str, fn(u64) -> Duration) = match bare {
            Bare::Seconds => ("0..=2^64-1 (seconds)", Duration::from_secs),
            Bare::Milliseconds => ("0..=2^64-1 (milliseconds)", Duration::from_millis),
        };
        return u64::try_from(n)
            .map(count)
            .map_err(|_| ConfigError::OutOfRange {
                node: parent.to_owned(),
                field,
                value: n,
                range,
            });
    }
    let Some(text) = value.as_string() else {
        return Err(ConfigError::WrongType {
            node: parent.to_owned(),
            field,
            expected: "an integer, or a duration with units such as \"10m\"",
        });
    };
    let invalid = |reason: String| ConfigError::InvalidValue {
        node: parent.to_owned(),
        field,
        value: text.to_owned(),
        reason,
    };
    let signed: jiff::SignedDuration = text
        .parse()
        .map_err(|e: jiff::Error| invalid(e.to_string()))?;
    Duration::try_from(signed).map_err(|_| invalid("must not be negative".into()))
}

/// The duration a child node names, when the child is there.
fn opt_duration(
    doc: &kdl::KdlDocument,
    parent: &str,
    field: &'static str,
    bare: Bare,
) -> Result<Option<Duration>, ConfigError> {
    doc.get(field)
        .and_then(|node| node.get(0))
        .map(|value| duration(value, parent, field, bare))
        .transpose()
}

/// The duration a child node names; the child must be there.
fn require_duration(
    doc: &kdl::KdlDocument,
    parent: &str,
    field: &'static str,
    bare: Bare,
) -> Result<Duration, ConfigError> {
    let node = doc.get(field).ok_or_else(|| ConfigError::MissingField {
        node: parent.to_owned(),
        field,
    })?;
    let value = node.get(0).ok_or_else(|| ConfigError::WrongType {
        node: parent.to_owned(),
        field,
        expected: "an integer, or a duration with units such as \"10m\"",
    })?;
    duration(value, parent, field, bare)
}

/// The one enum value a `field` node of `parent` names as its
/// argument.
fn one_enum<T: std::str::FromStr>(
    doc: &kdl::KdlDocument,
    parent: &str,
    field: &'static str,
) -> Result<T, ConfigError> {
    let node = doc.get(field).ok_or_else(|| ConfigError::MissingField {
        node: parent.to_owned(),
        field,
    })?;
    let mut values = node.entries().iter().filter(|e| e.name().is_none());
    let (Some(entry), None) = (values.next(), values.next()) else {
        return Err(ConfigError::InvalidValue {
            node: parent.to_owned(),
            field,
            value: node.to_string().trim().to_owned(),
            reason: "one value: a port transmits one way, and hears every way its modem does"
                .into(),
        });
    };
    let text = entry
        .value()
        .as_string()
        .ok_or_else(|| ConfigError::WrongType {
            node: parent.to_owned(),
            field,
            expected: "a string",
        })?;
    text.parse().map_err(|_| ConfigError::InvalidValue {
        node: parent.to_owned(),
        field,
        value: text.to_owned(),
        reason: "unknown value".into(),
    })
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
        let mqtt = parse_mqtt(doc)?;
        let rose = parse_rose(doc, &ports)?;
        let peers = parse_peers(doc)?;

        // The NET/ROM node's callsign must be one a port answers on:
        // it goes out in the NODES broadcasts, and a neighbor reaches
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
            mqtt,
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
    let children = children(node, "node")?;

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

    let alias = match opt_str_arg(children, "alias") {
        Some(text) => Alias::new(text).ok_or_else(|| ConfigError::InvalidValue {
            node: "node".into(),
            field: "alias",
            value: text.to_owned(),
            reason: "an alias is one to six characters".into(),
        })?,
        None => Alias::BLANK,
    };

    let telemetry = opt_bool(children, "node", "telemetry")?.unwrap_or(false);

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
fn parse_sessions(doc: &kdl::KdlDocument) -> Result<ukza::listen::Listen, ConfigError> {
    let node = require_node(doc, "sessions")?;
    let children = children(node, "sessions")?;
    let address = address_node(
        children,
        "sessions",
        "the session interface is served in one place",
    )?;
    match address_kind(address) {
        "tcp" => {
            let host = address_value(address, "sessions", "address tcp", "a host")?;
            let port = address
                .get(2)
                .and_then(kdl::KdlValue::as_integer)
                .ok_or_else(|| ConfigError::WrongType {
                    node: "sessions".into(),
                    field: "address tcp",
                    expected: "a port",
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
            Ok(ukza::listen::Listen::Tcp(std::net::SocketAddr::new(
                ip, port,
            )))
        }
        "unix" => {
            let path = address_value(address, "sessions", "address unix", "a path")?;
            Ok(ukza::listen::Listen::Unix(path.into()))
        }
        other => Err(ConfigError::InvalidValue {
            node: "sessions".into(),
            field: "address",
            value: other.to_owned(),
            reason: "expected tcp or unix".into(),
        }),
    }
}

/// The `mqtt` stanza: the broker the monitor's publisher speaks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MqttConfig {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) user: String,
    pub(crate) password: String,
}

fn parse_mqtt(doc: &kdl::KdlDocument) -> Result<Option<MqttConfig>, ConfigError> {
    let Some(node) = doc.get("mqtt") else {
        return Ok(None);
    };
    let children = children(node, "mqtt")?;
    let address = address_node(children, "mqtt", "a broker is one place")?;
    if address_kind(address) != "tcp" {
        return Err(ConfigError::InvalidValue {
            node: "mqtt".into(),
            field: "address",
            value: address_kind(address).to_owned(),
            reason: "a broker is reached over tcp".into(),
        });
    }
    let host = address_value(address, "mqtt", "address tcp", "a host")?.to_owned();
    let port = address
        .get(2)
        .and_then(kdl::KdlValue::as_integer)
        .ok_or_else(|| ConfigError::WrongType {
            node: "mqtt".into(),
            field: "address tcp",
            expected: "a port",
        })?;
    let port = u16::try_from(port).map_err(|_| ConfigError::OutOfRange {
        node: "mqtt".into(),
        field: "address tcp",
        value: port,
        range: "0..=65535",
    })?;
    Ok(Some(MqttConfig {
        host,
        port,
        user: opt_str_arg(children, "user").unwrap_or_default().to_owned(),
        password: opt_str_arg(children, "password")
            .unwrap_or_default()
            .to_owned(),
    }))
}

fn parse_modems(doc: &kdl::KdlDocument) -> Result<BTreeMap<String, ModemConfig>, ConfigError> {
    let mut modems = BTreeMap::new();
    for node in doc.nodes().iter().filter(|n| n.name().value() == "modem") {
        let name = first_str(node, "modem", "name (first argument)")?.to_owned();
        let label = format!("modem \"{name}\"");
        let children = children(node, &label)?;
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
        modems.insert(
            name.clone(),
            ModemConfig {
                name: name.into(),
                address,
            },
        );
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
        if !modems.contains_key(&*port.modem) {
            return Err(ConfigError::InvalidValue {
                node: format!("port \"{}\"", port.name),
                field: "modem",
                value: port.modem.to_string(),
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
        if let Some(other) = on_channel.insert((&*port.modem, &*port.channel), &port.name) {
            return Err(ConfigError::InvalidValue {
                node: format!("port \"{}\"", port.name),
                field: "channel",
                value: port.channel.to_string(),
                reason: format!("already port \"{other}\" on modem \"{}\"", port.modem),
            });
        }
    }
    if let Some(unused) = modems
        .keys()
        .find(|name| !ports.values().any(|p| p.modem == name.as_str()))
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
    let name = first_str(node, "port", "name (first argument)")?.to_owned();

    let children = children(node, &format!("port \"{name}\""))?;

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
        modem: modem.into(),
        channel: channel.into(),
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

/// A radio port's modulation and framing.
fn radio(children: &kdl::KdlDocument, port_label: &str) -> Result<Medium, ConfigError> {
    Ok(Medium::Radio {
        modulation: one_enum(children, port_label, "modulation")?,
        framing: one_enum(children, port_label, "framing")?,
    })
}

fn parse_arngll_security(node: &kdl::KdlNode, parent: &str) -> Result<ArngllSecurity, ConfigError> {
    use protocol::arngll::MicLen;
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
    let (pair_keys, index_keys) = parse_arngll_keys(children, &label)?;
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

/// A `key` node's first argument: an AES-128 key as 32 hexadecimal
/// digits.
fn parse_aes_key(
    label: &str,
    node: &kdl::KdlNode,
) -> Result<protocol::arngll::security::Key, ConfigError> {
    let text = node.get(0).and_then(|v| v.as_string()).unwrap_or_default();
    let invalid = || ConfigError::InvalidValue {
        node: label.to_owned(),
        field: "key",
        value: text.to_owned(),
        reason: "an AES-128 key is 32 hexadecimal digits".into(),
    };
    let mut octets = [0u8; 16];
    hex::decode_to_slice(text, &mut octets).map_err(|_| invalid())?;
    Ok(protocol::arngll::security::Key::new(octets))
}

/// The keys under a port's `security`: each names the peer it is
/// shared with, or the index it is known by, and not both.
#[allow(clippy::type_complexity)]
fn parse_arngll_keys(
    children: &kdl::KdlDocument,
    label: &str,
) -> Result<
    (
        std::collections::HashMap<HamAddr, protocol::arngll::security::Key>,
        BTreeMap<u8, protocol::arngll::security::Key>,
    ),
    ConfigError,
> {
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
                        node: label.to_owned(),
                        field: "key peer",
                        value: peer.to_owned(),
                        reason: e.to_string(),
                    })?;
                pair_keys.insert(addr, parse_aes_key(label, node)?);
            }
            (None, Some(index)) => {
                let index = index
                    .as_integer()
                    .and_then(|i| u8::try_from(i).ok())
                    .ok_or_else(|| ConfigError::InvalidValue {
                        node: label.to_owned(),
                        field: "key index",
                        value: index.to_string(),
                        reason: "an index is 0-255".into(),
                    })?;
                index_keys.insert(index, parse_aes_key(label, node)?);
            }
            _ => {
                return Err(ConfigError::InvalidValue {
                    node: label.to_owned(),
                    field: "key",
                    value: node.to_string(),
                    reason: "a key names a peer= or an index=, and not both".into(),
                });
            }
        }
    }
    Ok((pair_keys, index_keys))
}

fn parse_port_arngll(doc: &kdl::KdlDocument, parent: &str) -> Result<PortArngll, ConfigError> {
    let Some(node) = doc.get("arngll") else {
        return Ok(PortArngll::default());
    };
    let label = format!("{parent} arngll");
    let mut policy = PortArngll::default();
    if let Some(children) = node.children() {
        if let Some(d) = opt_duration(children, &label, "ack-timeout", Bare::Milliseconds)? {
            policy.ack_timeout = d;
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
        if let Some(enabled) = opt_bool(children, &label, "enabled")? {
            policy.enabled = enabled;
        }
        if let Some(v) = opt_int(children, "quality") {
            policy.quality = Some(to_quality(v, &label, "quality")?);
        }
        if let Some(normalize) = opt_bool(children, &label, "normalize")? {
            policy.normalize = normalize;
        }
    }
    Ok(policy)
}

fn parse_ax25_params(doc: &kdl::KdlDocument, parent: &str) -> Result<Ax25Params, ConfigError> {
    let mut params = Ax25Params::default();

    if let Some(d) = opt_duration(doc, parent, "t1", Bare::Milliseconds)? {
        params.link.t1 = d;
    }
    if let Some(d) = opt_duration(doc, parent, "t2", Bare::Milliseconds)? {
        params.link.t2 = d;
    }
    if let Some(d) = opt_duration(doc, parent, "t3", Bare::Milliseconds)? {
        params.link.t3 = d;
    }
    if let Some(v) = opt_int(doc, "n2") {
        params.link.n2 =
            NonZeroU8::new(to_u8(v, parent, "n2")?).ok_or_else(|| ConfigError::InvalidValue {
                node: parent.to_owned(),
                field: "n2",
                value: "0".into(),
                reason: "must be greater than zero".into(),
            })?;
    }
    if let Some(v) = opt_int(doc, "xid-retries") {
        params.link.xid_retries = to_u8(v, parent, "xid-retries")?;
    }
    if let Some(v) = opt_int(doc, "max-frame-size") {
        params.link.max_info_len = NonZeroU16::new(to_u16(v, parent, "max-frame-size")?)
            .ok_or_else(|| ConfigError::InvalidValue {
                node: parent.to_owned(),
                field: "max-frame-size",
                value: "0".into(),
                reason: "must be greater than zero".into(),
            })?;
    }
    if let Some(v) = opt_int(doc, "window-size") {
        params.link.window_size = WindowSize::new(to_u8(v, parent, "window-size")?, Modulus::Mod8)
            .ok_or_else(|| ConfigError::InvalidValue {
                node: parent.to_owned(),
                field: "window-size",
                value: v.to_string(),
                reason: "must be 1..=7 (Mod8 maximum)".into(),
            })?;
    }
    if let Some(node) = doc.get("kill-timeout") {
        params.kill_timeout = kill_timeout(node, parent)?;
    }
    if let Some(d) = opt_duration(doc, parent, "frame-lifetime", Bare::Milliseconds)? {
        params.frame_lifetime = Some(d);
    }
    if let Some(dama_slave) = opt_bool(doc, parent, "dama-slave")? {
        params.dama_slave = dama_slave;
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

    if params.link.t1.is_zero() {
        return Err(reject("t1", "0".into(), "must be greater than zero".into()));
    }
    if params.link.t2 >= params.link.t1 {
        return Err(reject(
            "t2",
            params.link.t2.as_millis().to_string(),
            format!("must be less than t1 ({}ms)", params.link.t1.as_millis(),),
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

    Ok(())
}

fn parse_digipeat_aliases(
    doc: &kdl::KdlDocument,
    parent: &str,
) -> Result<Vec<station::Id>, ConfigError> {
    let Some(node) = doc.get("digipeat-aliases") else {
        return Ok(Vec::new());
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

    let Some(node) = doc.get("peers") else {
        return Ok(BTreeMap::new());
    };

    let Some(children) = node.children() else {
        return Ok(BTreeMap::new());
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

        let mode_str = first_str(entry, &format!("peers {callsign}"), "mode")?;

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
    let children = children(node, "rose")?;
    let address_str = require_str_arg(children, "rose", "address")?;
    let address = RoseAddress::parse_str(address_str).map_err(|e| ConfigError::InvalidValue {
        node: "rose".into(),
        field: "address",
        value: address_str.to_owned(),
        reason: e.to_string(),
    })?;
    let routes = children
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "route")
        .map(|route| parse_rose_route(route, ports))
        .collect::<Result<Vec<_>, _>>()?;
    let params = parse_rose_params(children)?;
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

/// A `route` under `rose`: the prefix of the addresses it reaches, as
/// many digits of it as the mask says count, through a neighbor on a
/// port.
fn parse_rose_route(
    route: &kdl::KdlNode,
    ports: &BTreeMap<String, PortConfig>,
) -> Result<RoseRoute, ConfigError> {
    let prefix_str = first_str(route, "rose route", "prefix (first argument)")?;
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
    let mask = match route.get("mask").and_then(kdl::KdlValue::as_integer) {
        Some(m) => {
            Mask::new(to_u8(m, "rose route", "mask")?).ok_or_else(|| ConfigError::InvalidValue {
                node: "rose route".into(),
                field: "mask",
                value: m.to_string(),
                reason: "0 to 10 digits".into(),
            })?
        }
        None => digits,
    };
    let via = route
        .get("via")
        .and_then(|v| v.as_string())
        .ok_or(ConfigError::MissingField {
            node: "rose route".into(),
            field: "via",
        })?;
    let neighbor = station::Id::try_from(via).map_err(|e| ConfigError::InvalidValue {
        node: "rose route".into(),
        field: "via",
        value: via.to_owned(),
        reason: e.to_string(),
    })?;
    let port = named_port(route, "rose route", ports)?;
    Ok(RoseRoute {
        prefix,
        mask,
        neighbor,
        port,
    })
}

/// The ROSE timers and window: the defaults, with whatever the
/// operator set.
fn parse_rose_params(
    children: &kdl::KdlDocument,
) -> Result<protocol::rose::state::Params, ConfigError> {
    let mut params = protocol::rose::state::Params::default();
    let secs = |field: &'static str, into: &mut Duration| -> Result<(), ConfigError> {
        if let Some(d) = opt_duration(children, "rose", field, Bare::Seconds)? {
            *into = d;
        }
        Ok(())
    };
    secs("t1", &mut params.t1)?;
    secs("t2", &mut params.t2)?;
    secs("t3", &mut params.t3)?;
    secs("hold-back", &mut params.hold_back)?;
    if let Some(idle) = opt_duration(children, "rose", "idle", Bare::Seconds)? {
        params.idle = (!idle.is_zero()).then_some(idle);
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
    Ok(params)
}

fn parse_netrom(
    doc: &kdl::KdlDocument,
    ports: &BTreeMap<String, PortConfig>,
) -> Result<Option<NetromConfig>, ConfigError> {
    let Some(node) = doc.get("netrom") else {
        return Ok(None);
    };

    let children = children(node, "netrom")?;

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

    let broadcast_interval =
        require_duration(children, "netrom", "broadcast-interval", Bare::Seconds)?;

    let ttl_val = require_int(children, "netrom", "ttl")?;
    let ttl = to_u8(ttl_val, "netrom", "ttl")?;

    let min_q_val = require_int(children, "netrom", "min-quality")?;
    let min_quality = to_u8(min_q_val, "netrom", "min-quality")?;

    let max_dest_val = require_int(children, "netrom", "max-destinations")?;
    let max_destinations = to_nonzero_u16(max_dest_val, "netrom", "max-destinations")?;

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
        Some(v) => to_nonzero_u16(v, "netrom", "paclen")?,
        None => DEFAULT_PACLEN,
    };
    let n2 = match opt_int(children, "n2") {
        Some(v) => to_u8(v, "netrom", "n2")?,
        None => 5,
    };
    let ack_delay = opt_duration(children, "netrom", "ack-delay", Bare::Milliseconds)?
        .unwrap_or(Duration::from_millis(1000));

    let routes = children
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "route")
        .map(|route| parse_netrom_route(route, ports))
        .collect::<Result<Vec<_>, _>>()?;

    let inp3 = children.get("inp3").map(parse_inp3).transpose()?;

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

/// A `route` under `netrom`: a neighbor, the port it is on, the
/// quality the operator gives the link, and whether it speaks INP3.
fn parse_netrom_route(
    route: &kdl::KdlNode,
    ports: &BTreeMap<String, PortConfig>,
) -> Result<StaticRoute, ConfigError> {
    let call = first_str(route, "netrom route", "callsign (first argument)")?;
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
        .and_then(kdl::KdlValue::as_integer)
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
    Ok(StaticRoute {
        neighbor,
        port,
        quality,
        inp3,
    })
}

/// The `inp3` block under `netrom`: the defaults, with whatever the
/// operator set.
fn parse_inp3(node: &kdl::KdlNode) -> Result<Inp3Config, ConfigError> {
    let mut inp3 = Inp3Config::default();
    let Some(block) = node.children() else {
        return Ok(inp3);
    };
    let secs = |field: &'static str, into: &mut Duration| -> Result<(), ConfigError> {
        if let Some(d) = opt_duration(block, "netrom inp3", field, Bare::Seconds)? {
            *into = d;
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
    Ok(inp3)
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
                .map(|m| (&*m.name, m.address.to_string()))
                .collect::<Vec<_>>(),
            [
                ("tw", "http://127.0.0.1:50051/".to_owned()),
                ("udp", "http://[::1]:50061/".to_owned()),
            ]
        );
        assert_eq!(
            cfg.ports
                .values()
                .map(|p| (p.name.as_str(), &*p.modem, &*p.channel))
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
    fn the_mqtt_stanza_names_the_broker_and_its_credentials() {
        let config = Config::parse(&format!(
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
{VHF_ON_TW}
mqtt {{
    address tcp "mqtt.example.net" 1883
    user "u"
    password "p"
}}
"#
        ))
        .unwrap();
        assert_eq!(
            config.mqtt,
            Some(MqttConfig {
                host: "mqtt.example.net".into(),
                port: 1883,
                user: "u".into(),
                password: "p".into(),
            })
        );
    }

    #[test]
    fn a_broker_is_reached_over_tcp() {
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
{VHF_ON_TW}
mqtt {{
    address unix "/run/mqtt.sock"
}}
"#
        ))
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid value \"unix\" for 'address' in node 'mqtt': a broker is reached over tcp"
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
            ukza::listen::Listen::Tcp("[::1]:60052".parse().unwrap())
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
            ukza::listen::Listen::Unix("/run/ukza/sessions.sock".into())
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
        assert_eq!(vhf.ax25.link.t1, Duration::from_millis(3000));
        assert_eq!(vhf.ax25.link.t2, Duration::from_millis(1000));
        assert_eq!(vhf.ax25.link.t3, Duration::from_millis(30000));
        assert_eq!(vhf.ax25.link.n2.get(), 10);
        assert_eq!(vhf.ax25.link.max_info_len.get(), 256);
        assert_eq!(vhf.ax25.link.window_size.get(), 7);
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
        assert_eq!(netrom.max_destinations.get(), 200);
        assert_eq!(netrom.obsolescence_init, 6);
        assert_eq!(netrom.window, Window::new(4).unwrap());
        assert_eq!(netrom.paclen.get(), 236);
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
        assert_eq!(vhf.ax25.link.t1, Duration::from_millis(3000));
        assert_eq!(vhf.ax25.link.t2, Duration::from_millis(1000));
        assert_eq!(vhf.ax25.link.t3, Duration::from_millis(30000));
        assert_eq!(vhf.ax25.link.n2.get(), 10);
        assert_eq!(vhf.ax25.link.max_info_len.get(), 256);
        assert_eq!(vhf.ax25.link.window_size.get(), 7);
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
        assert_eq!(netrom.max_destinations.get(), 200);
        assert_eq!(netrom.obsolescence_init, 6);
        assert_eq!(netrom.window, Window::new(4).unwrap());
        assert_eq!(netrom.paclen.get(), 236);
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
                    neighbor: station::Id::try_from("VK2RZA").unwrap(),
                    port: port::num(1),
                },
                RoseRoute {
                    prefix: RoseAddress::parse_str("3020123456").unwrap(),
                    mask: Mask::new(6).unwrap(),
                    neighbor: station::Id::try_from("VK3ABC").unwrap(),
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
        assert_eq!(params.link.t1, Duration::from_millis(3000));
        assert_eq!(params.link.t2, Duration::from_millis(1000));
        assert_eq!(params.link.t3, Duration::from_secs(30));
        assert_eq!(params.link.n2.get(), 10);
        assert_eq!(params.link.max_info_len.get(), 256);
        assert_eq!(params.link.window_size.get(), 7);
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

    #[test]
    fn a_framing_reads_its_dotted_spelling_too_and_writes_the_plain_one() {
        assert_eq!("FX.25".parse::<Framing>(), Ok(Framing::Fx25));
        assert_eq!("IEEE802.15.4".parse::<Framing>(), Ok(Framing::Ieee802154));
        assert_eq!(Framing::Fx25.to_string(), "FX25");
        assert_eq!(Framing::Ieee802154.to_string(), "IEEE802154");
        assert_eq!(Framing::Hdlc.to_string(), "HDLC");
        assert_eq!(Modulation::G3ruh9600.to_string(), "G3RUH9600");
        assert!(
            "fx25".parse::<Framing>().is_err(),
            "spelled as the modem names it"
        );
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

    // --- Multi-modulation/framing ---

    #[test]
    fn a_port_transmits_with_one_framing_and_a_second_is_refused() {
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
        assert_eq!(
            Config::parse(input).unwrap_err().to_string(),
            "invalid value \"framing \"HDLC\" \"FX25\" \"IL2P\"\" for 'framing' in node 'port \"vhf\"': one value: a port transmits one way, and hears every way its modem does"
        );
    }

    #[test]
    fn a_port_transmits_with_one_modulation_and_a_second_is_refused() {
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
        assert!(
            Config::parse(input)
                .unwrap_err()
                .to_string()
                .contains("'modulation' in node 'port \"vhf\"': one value"),
        );
    }

    // --- AX.25 param validation ---

    /// Build a minimal config with a single port and custom AX.25 overrides.
    /// A radio port's default modulation and framing.
    fn defaults(port: &PortConfig) -> (Modulation, Framing) {
        let Medium::Radio {
            modulation,
            framing,
        } = port.medium
        else {
            panic!("{} is not a radio port", port.name);
        };
        (modulation, framing)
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
        assert_eq!(cfg.ports["vhf"].ax25.link.window_size.get(), 1);
        assert_eq!(cfg.ports["vhf"].ax25.link.n2.get(), 1);
        assert_eq!(cfg.ports["vhf"].ax25.link.max_info_len.get(), 1);
    }

    #[test]
    fn valid_ax25_max_window() {
        // window-size=7 is the Mod8 maximum.
        let cfg = Config::parse(&config_with_ax25("window-size 7")).unwrap();
        assert_eq!(cfg.ports["vhf"].ax25.link.window_size.get(), 7);
    }

    #[test]
    fn a_kill_timer_is_seconds_and_off_is_none() {
        let cfg = Config::parse(&config_with_ax25("")).unwrap();
        assert_eq!(
            cfg.ports["vhf"].ax25.kill_timeout,
            Some(Duration::from_secs(600))
        );
        let cfg = Config::parse(&config_with_ax25("kill-timeout 90")).unwrap();
        assert_eq!(
            cfg.ports["vhf"].ax25.kill_timeout,
            Some(Duration::from_secs(90))
        );
        for off in ["kill-timeout 0", "kill-timeout", "kill-timeout #null"] {
            let cfg = Config::parse(&config_with_ax25(off)).unwrap();
            assert_eq!(cfg.ports["vhf"].ax25.kill_timeout, None, "{off}");
        }
    }

    #[test]
    fn a_kill_timer_that_is_not_seconds_is_refused() {
        let refused = |bad: &str| {
            Config::parse(&config_with_ax25(bad))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            refused("kill-timeout \"soon\""),
            "invalid value \"soon\" for 'kill-timeout' in node 'port \"vhf\"': failed to parse input in the \"friendly\" duration format: expected duration to start with a unit value (a decimal integer) after an optional sign, but no integer was found"
        );
        for bad in ["kill-timeout #true", "kill-timeout 1.5"] {
            assert_eq!(
                refused(bad),
                "field 'kill-timeout' in node 'port \"vhf\"' must be an integer, or a duration with units such as \"10m\"",
                "{bad}"
            );
        }
        let cfg = Config::parse(&config_with_ax25("kill-timeout 65536")).unwrap();
        assert_eq!(
            cfg.ports["vhf"].ax25.kill_timeout,
            Some(Duration::from_secs(65536)),
            "a kill timer is no longer bounded to a u16 of seconds"
        );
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

    #[test]
    fn a_timer_takes_a_bare_integer_in_its_unit_or_a_duration_with_units() {
        let cfg = Config::parse(&config_with_ax25(
            "t1 \"2s\"\nt2 \"250ms\"\nt3 \"1m\"\nkill-timeout \"10m\"\nframe-lifetime \"1500ms\"",
        ))
        .unwrap();
        let ax25 = &cfg.ports["vhf"].ax25;
        assert_eq!(
            (
                ax25.link.t1,
                ax25.link.t2,
                ax25.link.t3,
                ax25.kill_timeout,
                ax25.frame_lifetime
            ),
            (
                Duration::from_secs(2),
                Duration::from_millis(250),
                Duration::from_secs(60),
                Some(Duration::from_secs(600)),
                Some(Duration::from_millis(1500)),
            )
        );
    }

    #[test]
    fn the_netrom_rose_and_inp3_timers_take_units_too() {
        let text = FULL_CONFIG
            .replace(
                "    broadcast-interval 3600\n",
                "    broadcast-interval \"1h\"\n",
            )
            .replace("    ttl 7\n", "    ttl 7\n    ack-delay \"250ms\"\n")
            .replace("        rtt-interval 30\n", "        rtt-interval \"4m\"\n")
            .replace(
                "    t1 30\n    idle 600\n",
                "    t1 \"3m\"\n    idle \"1h\"\n",
            );
        let cfg = Config::parse(&text).unwrap();
        let netrom = cfg.netrom.as_ref().unwrap();
        assert_eq!(
            (netrom.broadcast_interval, netrom.ack_delay),
            (Duration::from_secs(3600), Duration::from_millis(250))
        );
        assert_eq!(
            netrom.inp3.as_ref().unwrap().rtt_interval,
            Duration::from_secs(240)
        );
        let rose = cfg.rose.as_ref().unwrap();
        assert_eq!(
            (rose.params.t1, rose.params.idle),
            (Duration::from_secs(180), Some(Duration::from_secs(3600)))
        );
    }

    #[test]
    fn a_duration_that_is_not_one_is_refused_by_name() {
        let refused = |overrides: &str| {
            Config::parse(&config_with_ax25(overrides))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            [
                refused("t1 \"soon\""),
                refused("t1 \"-2s\""),
                refused("t1 #true"),
                refused("kill-timeout \"10 fortnights\""),
            ],
            [
                "invalid value \"soon\" for 't1' in node 'port \"vhf\"': failed to parse input in the \"friendly\" duration format: expected duration to start with a unit value (a decimal integer) after an optional sign, but no integer was found",
                "invalid value \"-2s\" for 't1' in node 'port \"vhf\"': must not be negative",
                "field 't1' in node 'port \"vhf\"' must be an integer, or a duration with units such as \"10m\"",
                "invalid value \"10 fortnights\" for 'kill-timeout' in node 'port \"vhf\"': failed to parse input in the \"friendly\" duration format: expected to find unit designator suffix (e.g., `years` or `secs`) after parsing integer"
            ]
        );
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    #[test]
    fn a_modem_name_and_a_channel_name_are_the_operators_words_and_not_each_other() {
        let modem = ModemName::from("tw0");
        let channel = ChannelName::from("2m".to_string());
        assert_eq!(modem, "tw0");
        assert_eq!(channel.to_string(), "2m");
        assert_eq!(&*channel, "2m");
        assert_eq!(channel.shared(), std::sync::Arc::from("2m"));
    }

    #[test]
    fn a_bounded_value_out_of_its_range_names_the_field_and_the_range() {
        let out = |field, value, range| {
            ConfigError::OutOfRange {
                node: "port".to_owned(),
                field,
                value,
                range,
            }
            .to_string()
        };
        fn said<T>(result: Result<T, ConfigError>) -> Result<T, String> {
            result.map_err(|e| e.to_string())
        }
        assert_eq!(
            said(to_quality(0, "port", "quality")),
            Err(out("quality", 0, "1..=255"))
        );
        assert_eq!(said(to_quality(255, "port", "quality")), Ok(Quality::MAX));
        assert_eq!(
            said(to_u8(256, "port", "n2")),
            Err(out("n2", 256, "0..=255"))
        );
        assert_eq!(
            said(to_nonzero_u16(0, "port", "paclen")),
            Err(out("paclen", 0, "1..=65535"))
        );
        assert_eq!(
            said(to_u16(-1, "port", "t1")),
            Err(out("t1", -1, "0..=65535"))
        );
        assert_eq!(
            said(to_usize(-1, "port", "depth")),
            Err(out("depth", -1, "0..=usize::MAX"))
        );
        assert_eq!(said(to_usize(7, "port", "depth")), Ok(7));
    }
}
