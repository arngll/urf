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
use protocol::ax25::state::Mod8Window;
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
// Digipeat
// ---------------------------------------------------------------------------

/// Which frames a port repeats.  AX.25 2.2 digipeats when the function
/// is enabled, a user parameter (C3.2), and LinBPQ's DIGIFLAG repeats
/// every frame, UI frames only, or none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, strum::EnumString, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum Digipeat {
    Off,
    UiOnly,
    #[default]
    On,
}

impl Digipeat {
    /// Whether a port set this way repeats a frame, a UI frame or not.
    pub(crate) fn repeats(self, ui: bool) -> bool {
        match self {
            Self::Off => false,
            Self::UiOnly => ui,
            Self::On => true,
        }
    }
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
const DEFAULT_WINDOW_SIZE: Mod8Window = Mod8Window::MAX;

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
    pub(crate) name: port::Name,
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
    /// heard.  Unset means the frame goes out by the port that answers
    /// to the last hop repeated, the station that transmits it.
    pub(crate) digipeat_to: Option<port::Id>,
    /// Which frames the port repeats; every one when unset.
    pub(crate) digipeat: Digipeat,
    pub(crate) digipeat_n_n: Vec<protocol::ax25::n_n::Alias>,
    pub(crate) digipeat_preempt: Option<protocol::ax25::preempt::Preempt>,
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
    /// How a unicast frame awaits its acknowledgment: 3000 ms a try,
    /// and 3 retries, by default.
    pub(crate) retry: protocol::arngll::retry::Policy,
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

/// How a port's unicast ARNGLL frames await acknowledgment when its
/// `arngll` block does not say.
const DEFAULT_ARNGLL_RETRY: protocol::arngll::retry::Policy = protocol::arngll::retry::Policy {
    ack_timeout: Duration::from_millis(3000),
    retries: 3,
};

impl Default for PortArngll {
    fn default() -> Self {
        Self {
            retry: DEFAULT_ARNGLL_RETRY,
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
    /// How long a neighbor that cannot be reached is passed over.
    pub(crate) out_of_order: Duration,
    /// The addresses this switch takes as its own besides `address`.
    pub(crate) coverage: Vec<RoseAddress>,
    /// The port calls for this switch that no listener takes are put
    /// through to its users on, if any.
    pub(crate) user_port: Option<port::Id>,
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
    pub(crate) sessions: packetd::listen::Listen,
    pub(crate) modems: BTreeMap<String, ModemConfig>,
    pub(crate) ports: BTreeMap<port::Name, PortConfig>,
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

/// A refused node as the operator wrote it, without the whitespace,
/// comments and terminator around it.
fn as_written(node: &kdl::KdlNode) -> String {
    let mut node = node.clone();
    node.clear_format();
    node.to_string()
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
            value: as_written(node),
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

/// A u8 that is not zero.
fn to_nonzero_u8(value: i128, parent: &str, field: &'static str) -> Result<NonZeroU8, ConfigError> {
    bounded(value, parent, field, "1..=255", |v| {
        u8::try_from(v).ok().and_then(NonZeroU8::new)
    })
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
            value: as_written(node),
            reason: "one value: a port transmits one way, and hears every way its modem does"
                .into(),
        });
    };
    enum_value(Some(entry.value()), parent, field)
}

/// The enum value a `field` node of `parent` names as its first
/// argument, when there is the node.
fn opt_enum<T: std::str::FromStr>(
    doc: &kdl::KdlDocument,
    parent: &str,
    field: &'static str,
) -> Result<Option<T>, ConfigError> {
    doc.get(field)
        .map(|node| enum_value(node.get(0), parent, field))
        .transpose()
}

/// `value`, the argument of a `field` node of `parent`, as the enum
/// value it names.
fn enum_value<T: std::str::FromStr>(
    value: Option<&kdl::KdlValue>,
    parent: &str,
    field: &'static str,
) -> Result<T, ConfigError> {
    let text = value
        .and_then(kdl::KdlValue::as_string)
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
fn parse_sessions(doc: &kdl::KdlDocument) -> Result<packetd::listen::Listen, ConfigError> {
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
            let port = to_u16(port, "sessions", "address tcp")?;
            let ip: std::net::IpAddr = host.parse().map_err(|_| ConfigError::InvalidValue {
                node: "sessions".into(),
                field: "address tcp",
                value: host.to_owned(),
                reason: "expected an IP address".into(),
            })?;
            Ok(packetd::listen::Listen::Tcp(std::net::SocketAddr::new(
                ip, port,
            )))
        }
        "unix" => {
            let path = address_value(address, "sessions", "address unix", "a path")?;
            Ok(packetd::listen::Listen::Unix(path.into()))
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
    let port = to_u16(port, "mqtt", "address tcp")?;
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
    ports: &BTreeMap<port::Name, PortConfig>,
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

fn parse_ports(doc: &kdl::KdlDocument) -> Result<BTreeMap<port::Name, PortConfig>, ConfigError> {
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
                value: port.name.to_string(),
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

fn parse_medium(children: &kdl::KdlDocument, port_label: &str) -> Result<Medium, ConfigError> {
    match opt_int(children, "rate") {
        Some(_) if children.get("modulation").is_some() || children.get("framing").is_some() => {
            Err(ConfigError::InvalidValue {
                node: port_label.to_owned(),
                field: "rate",
                value: "with modulation or framing".into(),
                reason: "a port on a wire has a rate, and a radio a modulation and framing".into(),
            })
        }
        Some(rate) => Ok(Medium::Wire {
            rate: u32::try_from(rate)
                .ok()
                .and_then(NonZeroU32::new)
                .ok_or_else(|| ConfigError::OutOfRange {
                    node: port_label.to_owned(),
                    field: "rate",
                    value: rate,
                    range: "1..=4294967295 (bits per second)",
                })?,
        }),
        None => radio(children, port_label),
    }
}

fn parse_port(node: &kdl::KdlNode, number: port::Id) -> Result<PortConfig, ConfigError> {
    let name = port::Name::from(first_str(node, "port", "name (first argument)")?);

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

    let medium = parse_medium(children, &port_label)?;
    let ax25 = parse_ax25_params(children, &port_label)?;

    let digipeat_aliases = parse_digipeat_aliases(children, &port_label)?;
    let digipeat_to = parse_digipeat_to(children, &port_label)?;

    let digipeat = opt_enum(children, &port_label, "digipeat")?.unwrap_or_default();
    let digipeat_n_n = parse_digipeat_n_n(children, &port_label)?;
    let digipeat_preempt = opt_enum(children, &port_label, "digipeat-preempt")?;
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
        digipeat,
        digipeat_n_n,
        digipeat_preempt,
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
                    value: as_written(node),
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
            policy.retry.ack_timeout = d;
        }
        if let Some(v) = opt_int(children, "retries") {
            policy.retry.retries = to_u8(v, &label, "retries")?;
        }
        if let Some(v) = opt_int(children, "beacon-interval") {
            let seconds = bounded(v, &label, "beacon-interval", "1..", |v| {
                u64::try_from(v).ok().filter(|&s| s > 0)
            })?;
            policy.beacon_interval = Some(Duration::from_secs(seconds));
        }
        if let Some(v) = opt_int(children, "protocol") {
            policy.protocol = bounded(v, &label, "protocol", "0..=2097151", |v| {
                u32::try_from(v)
                    .ok()
                    .filter(|&p| p <= protocol::arngll::beacon::MAX_PROTOCOL)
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
        params.link.n2 = to_nonzero_u8(v, parent, "n2")?;
    }
    if let Some(v) = opt_int(doc, "xid-retries") {
        params.link.xid_retries = to_u8(v, parent, "xid-retries")?;
    }
    if let Some(v) = opt_int(doc, "max-frame-size") {
        params.link.max_info_len = to_nonzero_u16(v, parent, "max-frame-size")?;
    }
    if let Some(v) = opt_int(doc, "window-size") {
        // The most a link asks for by default; a v2.2 link may agree to
        // more when it negotiates modulo 128.
        params.link.window_size = bounded(v, parent, "window-size", "1..=7", |v| {
            u8::try_from(v).ok().and_then(Mod8Window::new)
        })?;
    }
    if let Some(node) = doc.get("kill-timeout") {
        params.kill_timeout = kill_timeout(node, parent)?;
    }
    if let Some(d) = opt_duration(doc, parent, "frame-lifetime", Bare::Milliseconds)? {
        params.frame_lifetime = Some(d);
    }
    if let Some(compression) = opt_bool(doc, parent, "compression")? {
        params.link.compression = compression;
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

/// The port a port's digipeated frames leave by, when it names one.
fn parse_digipeat_to(
    doc: &kdl::KdlDocument,
    parent: &str,
) -> Result<Option<port::Id>, ConfigError> {
    opt_int(doc, "digipeat-to")
        .map(|n| {
            u16::try_from(n)
                .ok()
                .and_then(port::Id::new)
                .ok_or(ConfigError::OutOfRange {
                    node: parent.to_owned(),
                    field: "digipeat-to",
                    value: n,
                    range: "1..=65535",
                })
        })
        .transpose()
}

fn parse_digipeat_n_n(
    doc: &kdl::KdlDocument,
    parent: &str,
) -> Result<Vec<protocol::ax25::n_n::Alias>, ConfigError> {
    use protocol::ax25::n_n::Kind;
    let mut aliases: Vec<protocol::ax25::n_n::Alias> = Vec::new();
    for node in doc.nodes() {
        let (field, kind) = match node.name().value() {
            "digipeat-trace" => ("digipeat-trace", Kind::Trace),
            "digipeat-flood" => ("digipeat-flood", Kind::Flood),
            _ => continue,
        };
        let (name, alias) = n_n_alias(node, parent, field, kind)?;
        if aliases.iter().any(|a| a.name() == alias.name()) {
            return Err(ConfigError::InvalidValue {
                node: parent.to_owned(),
                field,
                value: name.to_owned(),
                reason: format!("{} is named twice", alias.name()),
            });
        }
        aliases.push(alias);
    }
    Ok(aliases)
}

fn n_n_alias<'a>(
    node: &'a kdl::KdlNode,
    parent: &str,
    field: &'static str,
    kind: protocol::ax25::n_n::Kind,
) -> Result<(&'a str, protocol::ax25::n_n::Alias), ConfigError> {
    let wrong = |expected| ConfigError::WrongType {
        node: parent.to_owned(),
        field,
        expected,
    };
    let name = node
        .get(0)
        .and_then(kdl::KdlValue::as_string)
        .ok_or_else(|| wrong("an alias name"))?;
    let hops = node
        .get("hops")
        .and_then(kdl::KdlValue::as_integer)
        .ok_or_else(|| wrong("hops=1..=7"))?;
    let out_of_range = || ConfigError::OutOfRange {
        node: parent.to_owned(),
        field,
        value: hops,
        range: "1..=7",
    };
    let honoured = u8::try_from(hops).map_err(|_| out_of_range())?;
    let alias = protocol::ax25::n_n::Alias::new(name, honoured, kind).map_err(|e| match e {
        protocol::ax25::n_n::Error::Hops(_) => out_of_range(),
        e => ConfigError::InvalidValue {
            node: parent.to_owned(),
            field,
            value: name.to_owned(),
            reason: e.to_string(),
        },
    })?;
    Ok((name, alias))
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

        let mode = mode_str
            .parse::<Version>()
            .map_err(|_| ConfigError::InvalidValue {
                node: "peers".into(),
                field: "mode",
                value: mode_str.to_string(),
                reason: "expected v20, v20+, v22, or auto".into(),
            })?;

        peers.insert(id, mode);
    }

    Ok(peers)
}

/// The port a route names, by name.  A route naming a port the file
/// does not define is a configuration error: it would be a route to
/// nowhere.
fn named_port(
    node: &kdl::KdlNode,
    label: &str,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<port::Id, ConfigError> {
    let name = node
        .get("port")
        .and_then(|v| v.as_string())
        .ok_or_else(|| ConfigError::MissingField {
            node: label.to_owned(),
            field: "port",
        })?;
    port_named(name, label, "port", ports)
}

/// The port called `name`, which `field` in node `label` names.
fn port_named(
    name: &str,
    label: &str,
    field: &'static str,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<port::Id, ConfigError> {
    ports.get(name).map(|port| port.number).ok_or_else(|| {
        let known: Vec<String> = ports.keys().map(|n| format!("\"{n}\"")).collect();
        ConfigError::InvalidValue {
            node: label.to_owned(),
            field,
            value: name.to_owned(),
            reason: format!("no such port; the ports are {}", known.join(", ")),
        }
    })
}

/// The addresses a ROSE switch covers besides its own, `coverage`'s
/// arguments, each a whole X.121 address.
fn parse_coverage(children: &kdl::KdlDocument) -> Result<Vec<RoseAddress>, ConfigError> {
    let Some(node) = children.get("coverage") else {
        return Ok(vec![]);
    };
    node.entries()
        .iter()
        .filter(|entry| entry.name().is_none())
        .map(|entry| {
            let written = entry.value().to_string();
            let digits = entry.value().as_string().unwrap_or(&written);
            RoseAddress::parse_str(digits).map_err(|e| ConfigError::InvalidValue {
                node: "rose".into(),
                field: "coverage",
                value: digits.to_owned(),
                reason: e.to_string(),
            })
        })
        .collect()
}

/// The port a ROSE switch puts calls through to its users on,
/// `user-port`, if it names one.
fn parse_user_port(
    children: &kdl::KdlDocument,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<Option<port::Id>, ConfigError> {
    opt_str_arg(children, "user-port")
        .map(|name| port_named(name, "rose", "user-port", ports))
        .transpose()
}

/// The `rose` block: `address`, `route "<prefix>" via="CALL" port=N`
/// lines (the mask is the prefix's digits unless `mask=` says), the
/// call's timers in seconds (`t1`, `t2`, `t3`, `hold-back`, `idle`)
/// and `window`, `max-calls`, `out-of-order`, `coverage` and
/// `user-port`.
fn parse_rose(
    doc: &kdl::KdlDocument,
    ports: &BTreeMap<port::Name, PortConfig>,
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
    let out_of_order = parse_out_of_order(children)?;
    let max_calls = parse_max_calls(children)?;
    let coverage = parse_coverage(children)?;
    let user_port = parse_user_port(children, ports)?;
    Ok(Some(RoseConfig {
        address,
        routes,
        params,
        max_calls,
        out_of_order,
        coverage,
        user_port,
    }))
}

/// How many calls a ROSE neighbor link holds at once: one to the LCI
/// field's top, 4095, which is what it holds when unset.
fn parse_max_calls(children: &kdl::KdlDocument) -> Result<MaxCalls, ConfigError> {
    let Some(v) = opt_int(children, "max-calls") else {
        return Ok(MaxCalls::default());
    };
    u16::try_from(v)
        .ok()
        .and_then(|n| MaxCalls::try_from(n).ok())
        .ok_or(ConfigError::OutOfRange {
            node: "rose".into(),
            field: "max-calls",
            value: v,
            range: "1..=4095",
        })
}

/// How long a ROSE neighbor that cannot be reached is out of order:
/// one to ten minutes, as Linux's `link_fail_timeout` bounds it, and
/// two when unset, its default.
fn parse_out_of_order(children: &kdl::KdlDocument) -> Result<Duration, ConfigError> {
    let Some(period) = opt_duration(children, "rose", "out-of-order", Bare::Seconds)? else {
        return Ok(crate::rose::OUT_OF_ORDER);
    };
    if (60..=600).contains(&period.as_secs()) {
        return Ok(period);
    }
    Err(ConfigError::OutOfRange {
        node: "rose".into(),
        field: "out-of-order",
        value: i128::from(period.as_secs()),
        range: "60..=600 seconds",
    })
}

/// A `route` under `rose`: the prefix of the addresses it reaches, as
/// many digits of it as the mask says count, through a neighbor on a
/// port.
fn parse_rose_route(
    route: &kdl::KdlNode,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<RoseRoute, ConfigError> {
    let prefix_str = first_str(route, "rose route", "prefix (first argument)")?;
    let parsed = u8::try_from(prefix_str.len())
        .ok()
        .and_then(Mask::new)
        .filter(|mask| mask.digits() > 0)
        .zip(RoseAddress::parse_str(&format!("{prefix_str:0<10}")).ok());
    let Some((digits, prefix)) = parsed else {
        return Err(ConfigError::InvalidValue {
            node: "rose route".into(),
            field: "prefix",
            value: prefix_str.to_owned(),
            reason: "1 to 10 digits".into(),
        });
    };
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
    ports: &BTreeMap<port::Name, PortConfig>,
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
    ports: &BTreeMap<port::Name, PortConfig>,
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
mod tests;

#[cfg(test)]
mod name_tests;
