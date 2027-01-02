//! KDL configuration parsing.
//!
//! Parse, don't validate: callsigns become `Callsign`, hamaddrs become
//! `HamAddr`, port names are validated, modulation/framing strings map
//! to enums.

use std::collections::{BTreeMap, HashMap};
use std::num::{NonZeroU8, NonZeroU16, NonZeroU32, NonZeroUsize};
use std::time::Duration;

use protocol::ax25::state::{DamaSlave, Mod8Window, RetriesRestart};
use protocol::hops::Hop;
use protocol::netrom::transport::Window;
use protocol::paclen::Range;
use urf::arngll::{Address, HamAddr};
use urf::ax25::wire::Workaround;
use urf::ax25::{N2, T1};
use urf::netrom::routing::Quality;
use urf::station;
use urf::station::wire::NeighborOptions;
use urf_protocol::ax25::Modulus;

use urf::kdl::{
    Error, Invalid, argument, arguments, block, bounded, integer_of, invalid, kdl_bool,
    kdl_bounded, kdl_duration, kdl_integer, kdl_node, kdl_str, kdl_strings, named_options,
    nodes_named, ranged, required, string_of,
};

use urf::packet::link::{Framing, Mode};
use urf::port;

use crate::modem_adapter::MAX_RAW_FRAME_SIZE;

mod schema;
mod summary;

// ---------------------------------------------------------------------------
// Digipeat
// ---------------------------------------------------------------------------

/// Which frames a port repeats.  AX.25 2.2 digipeats when the function
/// is enabled, a user parameter (C3.2), and LinBPQ's DIGIFLAG repeats
/// every frame, UI frames only, or none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, strum::EnumString, strum::Display)]
#[strum(serialize_all = "snake_case")]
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
    pub(crate) paclen: Range,
    /// Kill timer: a link idle this long with no user data is
    /// disconnected; none, never.
    pub(crate) kill_timeout: Option<Duration>,
    /// How long the port's medium may hold a copy of a frame, when it
    /// may duplicate or reorder them, as an IP path or a ring of
    /// digipeaters can; none on a medium that does neither.  Links on
    /// the port keep their sequence numbers clear of copies that old.
    pub(crate) frame_lifetime: Option<Duration>,
    /// Whether the port is a DAMA slave: a master coordinates the
    /// channel, and a link sends only in the turn a poll gives it.
    /// Default none.
    pub(crate) dama_slave: Option<DamaSlave>,
}

/// The window a link starts at unless the port says otherwise: all
/// modulo 8 allows.
const DEFAULT_WINDOW_SIZE: Mod8Window = Mod8Window::MAX;

const DEFAULT_MASTER_SILENCE: Duration = Duration::from_secs(180);

impl Default for Ax25Params {
    /// What a port runs its links with when the file says nothing: the
    /// v2.0 values, but a full window and LinBPQ's T2 and T3.
    fn default() -> Self {
        let link = protocol::ax25::state::Configured {
            window_size: DEFAULT_WINDOW_SIZE,
            t2: Duration::from_millis(1000),
            t3: Duration::from_secs(30),
            ..Default::default()
        };
        Self {
            paclen: Range::up_to(link.max_info_len),
            link,
            kill_timeout: Some(Duration::from_secs(600)),
            frame_lifetime: None,
            dama_slave: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Config structs
// ---------------------------------------------------------------------------

/// Node identity configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NodeConfig {
    /// Enable OpenTelemetry metrics export.  Default false.
    pub(crate) telemetry: bool,
    /// Maximum number of concurrent AX.25 links.  Default 1024.
    pub(crate) max_links: usize,
    pub(crate) retries_restart: RetriesRestart,
    pub(crate) missing_frame_limit: Option<NonZeroU8>,
    pub(crate) disconnect_within: Duration,
    pub(crate) remember_link: Duration,
}

/// A name the operator gave something, shared by reference count so
/// a log field or metrics label is a clone of it, not a copy of the
/// text.
macro_rules! shared_name {
    ($name:ident $(, $doc:literal)?) => {
        $(#[doc = $doc])?
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub(crate) struct $name(std::sync::Arc<str>);

        impl From<&str> for $name {
            fn from(name: &str) -> Self {
                Self(std::sync::Arc::from(name))
            }
        }

        impl From<String> for $name {
            fn from(name: String) -> Self {
                Self(std::sync::Arc::from(name))
            }
        }

        impl std::ops::Deref for $name {
            type Target = str;

            fn deref(&self) -> &str {
                &self.0
            }
        }

        impl std::borrow::Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                &*self.0 == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                &*self.0 == *other
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

/// Default maximum number of concurrent links.
///
/// Zero is valid (digipeat-only node with no connected-mode links).
pub(crate) const DEFAULT_MAX_LINKS: usize = 1024;
pub(crate) const DEFAULT_DISCONNECT_WITHIN: Duration = Duration::from_secs(30);
pub(crate) const DEFAULT_REMEMBER_LINK: Duration = Duration::from_secs(60 * 60);

/// How long a neighbor that cannot be reached is passed over when the
/// operator does not say: Linux's `ROSE_DEFAULT_FAIL_TIMEOUT`.
pub(crate) const OUT_OF_ORDER: Duration = Duration::from_secs(120);

shared_name!(
    ModemName,
    "A modem's name, as the operator gave it: what a port names to say which modem it is on."
);
shared_name!(
    ChannelName,
    "A channel's name on its modem, as the operator and the modem both call it."
);
shared_name!(SwitchName);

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
    pub(crate) address: urf::dial::Address,
}

/// What a port's frames go over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Medium {
    /// A radio: how the port transmits.  It hears every way its modem
    /// does.
    Radio(Mode),
    /// A wire, such as an IP path, at a rate in bits per second:
    /// nothing on it is modulated or framed.
    Wire { rate: NonZeroU32 },
}

impl Medium {
    /// The rate frames cross the medium at, in bits per second, which
    /// is what the T1 floor is reckoned from.
    pub(crate) fn rate(&self) -> NonZeroU32 {
        match self {
            Self::Radio(mode) => mode.modulation.baud_rate(),
            Self::Wire { rate } => *rate,
        }
    }

    fn longest_arngll_frame(&self) -> usize {
        match self {
            Self::Radio(mode) => mode.modulation.longest_hdlc_frame(),
            Self::Wire { .. } => MAX_RAW_FRAME_SIZE,
        }
    }
}

/// Per-port configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PortConfig {
    pub(crate) name: port::Name,
    /// The port's place in the file: what the switch routes by.
    /// Unique among the ports.
    pub(crate) number: port::Num,
    /// The modem the port is on, by its name in the `modem` table.
    pub(crate) modem: ModemName,
    /// The channel of that modem.
    pub(crate) channel: ChannelName,
    /// What the port's frames go over.
    pub(crate) medium: Medium,
    pub(crate) ax25: Ax25Params,
    pub(crate) switch: Option<SwitchName>,
    pub(crate) bound: Vec<Hop>,
    /// Which frames the port repeats; every one when unset.
    pub(crate) digipeat: Digipeat,
    pub(crate) digipeat_n_n: Vec<protocol::ax25::n_n::Alias>,
    pub(crate) digipeat_preempt: Option<protocol::ax25::preempt::Preempt>,
    /// How the port does NET/ROM, where it does.
    pub(crate) netrom: Option<PortNetrom>,
    pub(crate) find_flexnet_neighbors: bool,
    /// How the port acknowledges ARNGLL.
    pub(crate) arngll: PortArngll,
    pub(crate) long_info_fields: bool,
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
    pub(crate) network_name: Option<protocol::arngll::beacon::NetworkName>,
    /// The network the port's frames are on.
    pub(crate) netid: protocol::arngll::NetworkId,
    /// How the port's frames are secured, when they are.
    pub(crate) security: Option<ArngllSecurity>,
    pub(crate) largest_packet: NonZeroU16,
}

/// How a port's unicast ARNGLL frames await acknowledgment when its
/// `arngll` block does not say.
const DEFAULT_ARNGLL_RETRY: protocol::arngll::retry::Policy =
    protocol::arngll::retry::Policy { ack_timeout: Duration::from_millis(3000), retries: 3 };

impl Default for PortArngll {
    fn default() -> Self {
        Self {
            retry: DEFAULT_ARNGLL_RETRY,
            beacon_interval: None,
            protocol: 1,
            network_name: None,
            netid: protocol::arngll::NetworkId::default(),
            security: None,
            largest_packet: protocol::ax25::state::Configured::default().max_info_len,
        }
    }
}

/// A port's ARNGLL security: the `security` block in its `arngll` block
/// (docs/packetd/design/arngll-security.md).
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PortNetrom {
    /// What a neighbor first heard on this port is worth; the node's
    /// `quality` when unset.
    pub(crate) quality: Option<Quality>,
    /// Whether routes heard on this port are rescaled by what the far
    /// end thinks of its link to us.  Default false.
    pub(crate) normalize: bool,
    pub(crate) broadcast: Broadcast,
    pub(crate) broadcast_interval: Option<Duration>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, strum::EnumString)]
#[strum(serialize_all = "snake_case")]
pub(crate) enum Broadcast {
    #[default]
    All,
    Own,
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
    /// Between tellings of new nodes.  Default 10 s.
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
    /// What a neighbor first heard is worth, on a port that does not
    /// say otherwise.
    pub(crate) quality: Quality,
    /// NODES broadcast interval (config value is in seconds, not ms like AX.25 timers).
    pub(crate) broadcast_interval: Duration,
    pub(crate) ttl: u8,
    pub(crate) min_quality: u8,
    pub(crate) max_destinations: NonZeroU16,
    pub(crate) obsolescence_init: NonZeroU8,
    /// The window proposed for a circuit, and the most accepted.
    pub(crate) window: Window,
    /// The most information in one circuit frame.  Default 236.
    pub(crate) paclen: NonZeroU16,
    /// T1 expiries before a circuit is given up.  Default 5.
    pub(crate) n2: u8,
    /// How long a circuit's acknowledgment waits for a frame to ride
    /// on.  Default 1000 ms.
    pub(crate) ack_delay: Duration,
    /// INP3, where the node does it.
    pub(crate) inp3: Option<Inp3Config>,
}

/// How the node does ROSE: the `rose` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RoseConfig {
    /// The call's timers and window.
    pub(crate) params: protocol::rose::state::Params,
    /// How long a neighbor that cannot be reached is passed over.
    pub(crate) out_of_order: Duration,
    pub(crate) user_access: Option<UserAccess>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UserAccess {
    /// The port calls for this switch that no listener takes are put
    /// through to its users on, if any.
    pub(crate) port: Option<port::Num>,
    pub(crate) link_resets: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SpanningTree {
    pub(crate) priority: u8,
}

const DEFAULT_PRIORITY: u8 = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Client {
    /// Where the session interface is served.
    pub(crate) address: urf::listen::Listen,
    pub(crate) descriptors: Option<urf::dial::SocketPath>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FlexnetConfig {
    pub(crate) version: Option<protocol::ax25::Version>,
}

/// Top-level daemon configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) node: NodeConfig,
    pub(crate) control: urf::dial::SocketPath,
    pub(crate) client: Option<Client>,
    pub(crate) modems: BTreeMap<String, ModemConfig>,
    pub(crate) ports: BTreeMap<port::Name, PortConfig>,
    pub(crate) spanning_trees: BTreeMap<SwitchName, SpanningTree>,
    pub(crate) netrom: Option<NetromConfig>,
    pub(crate) rose: Option<RoseConfig>,
    pub(crate) flexnet: Option<FlexnetConfig>,
    /// The MQTT broker the monitor publishes to, when there is one.
    pub(crate) mqtt: Option<MqttConfig>,
    /// Per-peer AX.25 version overrides.
    pub(crate) peers: BTreeMap<station::Id, protocol::ax25::Version>,
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

/// A refused node as the operator wrote it, without the whitespace,
/// comments and terminator around it.
fn as_written(node: &kdl::KdlNode) -> String {
    let mut node = node.clone();
    node.clear_format();
    node.to_string()
}

/// A port's kill timer: seconds, or `#null`, or no argument at all
/// for a link that is never reaped for being idle.  `0` is the
/// wire spelling of none, kept for the operators who wrote it.
fn kill_timeout(node: &kdl::KdlNode) -> Result<Option<Duration>, Invalid> {
    let Some(value) = node.get(0) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let timeout = urf::kdl::duration_value("kill_timeout", value)?;
    Ok((!timeout.is_zero()).then_some(timeout))
}

/// The one enum value a `field` node names as its argument.
fn one_enum<T: std::str::FromStr>(doc: &kdl::KdlDocument, field: &str) -> Result<T, Error> {
    let node = kdl_node(doc, field).ok_or_else(|| Error::Missing(field.to_owned()))?;
    let mut values = node.entries().iter().filter(|e| e.name().is_none());
    let (Some(entry), None) = (values.next(), values.next()) else {
        return Err(invalid(
            field,
            as_written(node),
            "one value: a port transmits one way, and hears every way its modem does",
        )
        .into());
    };
    Ok(enum_value(field, &string_of(field, entry.value())?)?)
}

/// The enum value a `field` node names as its first argument, when
/// there is the node.
fn opt_enum<T: std::str::FromStr>(
    doc: &kdl::KdlDocument,
    field: &str,
) -> Result<Option<T>, Invalid> {
    kdl_str(doc, field)?.map(|text| enum_value(field, &text)).transpose()
}

fn enum_value<T: std::str::FromStr>(field: &str, text: &str) -> Result<T, Invalid> {
    text.parse().map_err(|_| invalid(field, text, "unknown value"))
}

fn quality(doc: &kdl::KdlDocument, field: &str) -> Result<Option<Quality>, Invalid> {
    kdl_bounded(doc, field, "an integer from 1 to 255", |n| {
        u8::try_from(n).ok().and_then(Quality::new)
    })
}

fn required_field<T>(
    doc: &kdl::KdlDocument,
    field: &str,
    read: fn(&kdl::KdlDocument, &str) -> Result<Option<T>, Invalid>,
) -> Result<T, Error> {
    required(read(doc, field)?, field)
}

fn nonzero_duration(doc: &kdl::KdlDocument, field: &str) -> Result<Option<Duration>, Invalid> {
    match kdl_duration(doc, field)? {
        Some(duration) if duration.is_zero() => {
            Err(invalid(field, "0", "must be greater than zero"))
        }
        duration => Ok(duration),
    }
}

fn nonzero_u8(doc: &kdl::KdlDocument, field: &str) -> Result<Option<NonZeroU8>, Invalid> {
    kdl_bounded(doc, field, "an integer from 1 to 255", |n| {
        u8::try_from(n).ok().and_then(NonZeroU8::new)
    })
}

fn bounded_n2(doc: &kdl::KdlDocument, field: &str) -> Result<Option<N2>, Invalid> {
    kdl_bounded(doc, field, &format!("an integer from 1 to {}", N2::MOST), |n| {
        u8::try_from(n).ok().and_then(N2::new)
    })
}

fn bounded_t1(doc: &kdl::KdlDocument, field: &str) -> Result<Option<T1>, Invalid> {
    let bounded = |length| {
        T1::new(length).ok_or_else(|| {
            let expected = format!("expected {:?} to {:?}", T1::LEAST, T1::MOST);
            invalid(field, format!("{length:?}"), expected)
        })
    };
    kdl_duration(doc, field)?.map(bounded).transpose()
}

fn nonzero_u16(doc: &kdl::KdlDocument, field: &str) -> Result<Option<NonZeroU16>, Invalid> {
    kdl_integer(doc, field)?.map(|n| nonzero_u16_of(field, n)).transpose()
}

fn nonzero_u16_of(field: &str, n: i128) -> Result<NonZeroU16, Invalid> {
    bounded(field, n, "an integer from 1 to 65535", |n| {
        u16::try_from(n).ok().and_then(NonZeroU16::new)
    })
}

// ---------------------------------------------------------------------------
// Parsing implementation
// ---------------------------------------------------------------------------

impl Config {
    /// Parse a KDL document into a typed `Config`.
    pub(crate) fn from_kdl(doc: &kdl::KdlDocument) -> Result<Self, Error> {
        let node = parse_node(doc)?;
        let control = parse_control(doc)?;
        let client = parse_client(doc)?;
        let modems = parse_modems(doc)?;
        let ports = parse_ports(doc, &node)?;
        check_ports_on_modems(&modems, &ports)?;
        check_switch_networks(&ports)?;
        check_bound_stations(&ports)?;
        let spanning_trees = parse_switches(doc, &ports)?;
        let netrom = parse_netrom(doc)?;
        let mqtt = parse_mqtt(doc)?;
        let rose = parse_rose(doc, &ports)?;
        let flexnet = parse_flexnet(doc, &ports)?;
        let peers = parse_peers(doc)?;

        Ok(Config {
            node,
            control,
            client,
            modems,
            ports,
            spanning_trees,
            netrom,
            rose,
            flexnet,
            mqtt,
            peers,
        })
    }

    /// Parse a KDL string into a typed `Config`.
    pub(crate) fn parse(input: &str) -> Result<Self, Error> {
        Self::from_kdl(&schema::audited(input)?)
    }
}

fn parse_node(doc: &kdl::KdlDocument) -> Result<NodeConfig, Error> {
    let Some(node) = kdl_node(doc, "node") else {
        return Ok(NodeConfig {
            telemetry: false,
            max_links: DEFAULT_MAX_LINKS,
            retries_restart: RetriesRestart::default(),
            missing_frame_limit: None,
            disconnect_within: DEFAULT_DISCONNECT_WITHIN,
            remember_link: DEFAULT_REMEMBER_LINK,
        });
    };
    parse_node_keys(block(node, "node")?).map_err(|e| e.under("node").into())
}

fn parse_node_keys(children: &kdl::KdlDocument) -> Result<NodeConfig, Invalid> {
    Ok(NodeConfig {
        telemetry: kdl_bool(children, "telemetry")?.unwrap_or(false),
        max_links: urf::kdl::kdl_usize(children, "max_links")?.unwrap_or(DEFAULT_MAX_LINKS),
        retries_restart: match kdl_bool(children, "n2_restarts_on_progress")? {
            Some(true) => RetriesRestart::OnProgress,
            Some(false) | None => RetriesRestart::WhenRecovered,
        },
        missing_frame_limit: nonzero_u8(children, "missing_frame_limit")?,
        disconnect_within: kdl_duration(children, "disconnect_within")?
            .unwrap_or(DEFAULT_DISCONNECT_WITHIN),
        remember_link: kdl_duration(children, "remember_link")?.unwrap_or(DEFAULT_REMEMBER_LINK),
    })
}

/// The one `address` node of `children`, whose first argument names
/// its kind.  A second address is refused with `only` as the reason.
fn address_node<'a>(children: &'a kdl::KdlDocument, only: &str) -> Result<&'a kdl::KdlNode, Error> {
    let mut addresses = nodes_named(children, "address");
    let node = addresses.next().ok_or_else(|| Error::Missing("address".into()))?;
    if let Some(second) = addresses.next() {
        let kind = second.get(0).map(urf::kdl::shown).unwrap_or_default();
        return Err(invalid("address", kind, only).into());
    }
    Ok(node)
}

/// `clients { address tcp "host" port }` or `clients { address unix
/// "path" }`: where the session daemon reaches this node.
fn parse_client(doc: &kdl::KdlDocument) -> Result<Option<Client>, Error> {
    let Some(node) = kdl_node(doc, "clients") else {
        return Ok(None);
    };
    let children = block(node, "clients")?;
    let read = || {
        let address = address_node(children, "the session interface is served in one place")?;
        Ok(Client {
            address: urf::kdl::listen_address(address, "address")?,
            descriptors: parse_descriptors(children)?,
        })
    };
    read().map(Some).map_err(|e: Error| e.under("clients"))
}

fn parse_descriptors(children: &kdl::KdlDocument) -> Result<Option<urf::dial::SocketPath>, Error> {
    let mut sockets = nodes_named(children, "descriptors");
    let Some(node) = sockets.next() else {
        return Ok(None);
    };
    if let Some(second) = sockets.next() {
        let kind = second.get(0).map(urf::kdl::shown).unwrap_or_default();
        return Err(invalid("descriptors", kind, "descriptors are passed on one socket").into());
    }
    Ok(Some(urf::kdl::socket_path(node, "descriptors")?))
}

fn parse_control(doc: &kdl::KdlDocument) -> Result<urf::dial::SocketPath, Error> {
    let node = kdl_node(doc, "control").ok_or_else(|| Error::Missing("control".into()))?;
    let children = block(node, "control")?;
    let read = || -> Result<urf::dial::SocketPath, Error> {
        let address = address_node(children, "the control socket is in one place")?;
        Ok(urf::kdl::socket_path(address, "address")?)
    };
    read().map_err(|e| e.under("control"))
}

/// The `mqtt` stanza: the broker the monitor's publisher speaks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MqttConfig {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) user: String,
    pub(crate) password: String,
}

fn parse_mqtt(doc: &kdl::KdlDocument) -> Result<Option<MqttConfig>, Error> {
    let Some(node) = kdl_node(doc, "mqtt") else {
        return Ok(None);
    };
    let children = block(node, "mqtt")?;
    let read = || -> Result<MqttConfig, Error> {
        let address = address_node(children, "a broker is one place")?;
        let kind = address.get(0).and_then(kdl::KdlValue::as_string).unwrap_or_default();
        if kind != "tcp" {
            return Err(invalid("address", kind, "a broker is reached over tcp").into());
        }
        let (host, port) = urf::kdl::tcp_address(address, "address tcp")?;
        Ok(MqttConfig {
            host,
            port,
            user: kdl_str(children, "user")?.unwrap_or_default(),
            password: kdl_str(children, "password")?.unwrap_or_default(),
        })
    };
    read().map(Some).map_err(|e| e.under("mqtt"))
}

fn parse_modems(doc: &kdl::KdlDocument) -> Result<BTreeMap<String, ModemConfig>, Error> {
    let mut modems = BTreeMap::new();
    for node in nodes_named(doc, "modem") {
        let name = argument(node, "modem")?;
        let label = format!("modem \"{name}\"");
        let children = block(node, &label)?;
        let read = || -> Result<urf::dial::Address, Error> {
            let address = address_node(children, "a modem is at one address")?;
            Ok(urf::kdl::service_address(address, "address")?)
        };
        let address = read().map_err(|e| e.under(&label))?;
        if modems.contains_key(&name) {
            return Err(invalid("modem", name, "duplicate modem name").into());
        }
        modems.insert(name.clone(), ModemConfig { name: name.into(), address });
    }
    if modems.is_empty() {
        return Err(Error::Missing("modem".into()));
    }
    Ok(modems)
}

/// Every port is on a channel of a modem in the table, every modem
/// has a port on it, and no channel has two ports.
fn check_ports_on_modems(
    modems: &BTreeMap<String, ModemConfig>,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<(), Error> {
    let mut on_channel: BTreeMap<(&str, &str), &str> = BTreeMap::new();
    for port in ports.values() {
        let label = format!("port \"{}\"", port.name);
        if !modems.contains_key(&*port.modem) {
            return Err(invalid(
                "modem",
                &port.modem,
                format!(
                    "no such modem; the modems are {}",
                    modems.keys().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", ")
                ),
            )
            .under(&label)
            .into());
        }
        if let Some(other) = on_channel.insert((&*port.modem, &*port.channel), &port.name) {
            return Err(invalid(
                "channel",
                &port.channel,
                format!("already port \"{other}\" on modem \"{}\"", port.modem),
            )
            .under(&label)
            .into());
        }
    }
    if let Some(unused) =
        modems.keys().find(|name| !ports.values().any(|p| p.modem == name.as_str()))
    {
        return Err(invalid("modem", unused, "no port is on it").into());
    }
    Ok(())
}

fn switched(
    ports: &BTreeMap<port::Name, PortConfig>,
) -> impl Iterator<Item = (&PortConfig, &SwitchName)> {
    ports.values().filter_map(|port| Some((port, port.switch.as_ref()?)))
}

fn check_switch_networks(ports: &BTreeMap<port::Name, PortConfig>) -> Result<(), Invalid> {
    for (port, switch) in switched(ports) {
        let netid = port.arngll.netid;
        let mut joined =
            switched(ports).filter(|(_, other)| *other == switch).map(|(port, _)| port);
        let Some(other) = joined.find(|other| other.arngll.netid != netid) else {
            continue;
        };
        let why = format!(
            "port \"{}\" of switch \"{switch}\" has netid {}, and the ports of a switch are on \
             one network",
            other.name, other.arngll.netid
        );
        return Err(invalid("netid", netid, why).under(&format!("port \"{}\" arngll", port.name)));
    }
    Ok(())
}

fn check_bound_stations(ports: &BTreeMap<port::Name, PortConfig>) -> Result<(), Invalid> {
    let mut bound = HashMap::new();
    for (port, switch) in switched(ports) {
        for station in &port.bound {
            let other = *bound.entry((switch, *station)).or_insert(&port.name);
            if *other != port.name {
                let why = format!(
                    "port \"{other}\" of switch \"{switch}\" binds it too, and a station is bound on \
                     one port of a switch"
                );
                return Err(invalid("bind", station, why).under(&format!("port \"{}\"", port.name)));
            }
        }
    }
    Ok(())
}

fn parse_switches(
    doc: &kdl::KdlDocument,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<BTreeMap<SwitchName, SpanningTree>, Error> {
    let mut trees = BTreeMap::new();
    for node in nodes_named(doc, "switch") {
        let name = SwitchName::from(argument(node, "switch")?);
        if !ports.values().any(|port| port.switch.as_ref() == Some(&name)) {
            return Err(invalid("switch", name, "no port names this switch").into());
        }
        let label = format!("switch \"{name}\"");
        let tree = parse_spanning_tree(block(node, &label)?).map_err(|e| e.under(&label))?;
        if trees.contains_key(&name) {
            return Err(invalid("switch", name, "duplicate switch name").into());
        }
        trees.insert(name, tree);
    }
    Ok(trees.into_iter().filter_map(|(name, tree)| Some((name, tree?))).collect())
}

fn parse_spanning_tree(children: &kdl::KdlDocument) -> Result<Option<SpanningTree>, Invalid> {
    let priority =
        kdl_bounded(children, "priority", "an integer from 0 to 255", |n| u8::try_from(n).ok())?
            .unwrap_or(DEFAULT_PRIORITY);
    let on = kdl_bool(children, "spanning_tree")?.unwrap_or(false);
    Ok(on.then_some(SpanningTree { priority }))
}

fn parse_ports(
    doc: &kdl::KdlDocument,
    of_node: &NodeConfig,
) -> Result<BTreeMap<port::Name, PortConfig>, Error> {
    let mut ports = BTreeMap::new();

    for (at, node) in nodes_named(doc, "port").enumerate() {
        // A port is numbered by where it stands in the file, so no
        // two can claim one number and none can be left out.
        // The top number is the loopback's, which no port may take.
        let number = bounded("port", at as i128 + 1, "at most 65534 ports", |n| {
            u16::try_from(n).ok().filter(|&n| n <= port::HIGHEST).and_then(port::Num::new)
        })?;
        let port = parse_port(node, number, of_node)?;
        if ports.contains_key(&port.name) {
            return Err(invalid("port", &port.name, "duplicate port name").into());
        }
        ports.insert(port.name.clone(), port);
    }

    if ports.is_empty() {
        return Err(Error::Missing("port".into()));
    }

    Ok(ports)
}

fn parse_medium(children: &kdl::KdlDocument) -> Result<Medium, Error> {
    let rate =
        kdl_bounded(children, "rate", "an integer from 1 to 4294967295 (bits per second)", |n| {
            u32::try_from(n).ok().and_then(NonZeroU32::new)
        });
    match rate? {
        Some(_) if children.get("modulation").is_some() || children.get("framing").is_some() => {
            Err(invalid(
                "rate",
                "with modulation or framing",
                "a port on a wire has a rate, and a radio a modulation and framing",
            )
            .into())
        }
        Some(rate) => Ok(Medium::Wire { rate }),
        None => radio(children),
    }
}

fn port_name(text: &str) -> Result<port::Name, Invalid> {
    text.parse::<port::Name>().map_err(|e| invalid("port", text, e.to_string()))
}

fn parse_port(
    node: &kdl::KdlNode,
    number: port::Num,
    of_node: &NodeConfig,
) -> Result<PortConfig, Error> {
    let name = port_name(&argument(node, "port")?)?;
    let label = format!("port \"{name}\"");
    let children = block(node, &label)?;
    let read = || -> Result<PortConfig, Error> {
        let medium = parse_medium(children)?;
        Ok(PortConfig {
            number,
            modem: required(kdl_str(children, "modem")?, "modem")?.into(),
            channel: required(kdl_str(children, "channel")?, "channel")?.into(),
            ax25: parse_ax25_params(children, of_node, &medium)?,
            arngll: parse_port_arngll(children, &medium)?,
            medium,
            switch: kdl_str(children, "switch")?.map(Into::into),
            bound: parse_bind(children)?,
            digipeat: opt_enum(children, "digipeat")?.unwrap_or_default(),
            digipeat_n_n: parse_digipeat_n_n(children)?,
            digipeat_preempt: opt_enum(children, "digipeat_preempt")?,
            netrom: parse_port_netrom(children)?,
            find_flexnet_neighbors: parse_port_flexnet(children)?,
            long_info_fields: long_info_fields(node)?,
            name: name.clone(),
        })
    };
    read().map_err(|e| e.under(&label))
}

fn parse_bind(children: &kdl::KdlDocument) -> Result<Vec<Hop>, Invalid> {
    let mut bound = Vec::new();
    for text in kdl_strings(children, "bind")? {
        let address = Address::parse(&text).map_err(|e| invalid("bind", &text, e.to_string()))?;
        bound.extend(text.parse().ok().map(Hop::Ax25));
        bound.push(Hop::Arngll(address));
    }
    Ok(bound)
}

fn long_info_fields(node: &kdl::KdlNode) -> Result<bool, Invalid> {
    let mut given = NeighborOptions::default();
    for name in named_options(node) {
        given.add_named(name).map_err(|why| invalid("options", name, why.to_string()))?;
        if name.parse() != Ok(Workaround::LongInfoFields) {
            return Err(invalid("options", name, "a neighbor's option, not a port's"));
        }
    }
    Ok(!given.link.is_empty())
}

/// A radio port's modulation and framing.
fn radio(children: &kdl::KdlDocument) -> Result<Medium, Error> {
    Ok(Medium::Radio(Mode {
        modulation: one_enum(children, "modulation")?,
        framing: one_enum(children, "framing")?,
    }))
}

fn parse_arngll_security(node: &kdl::KdlNode) -> Result<ArngllSecurity, Error> {
    use protocol::arngll::MicLen;
    let empty = kdl::KdlDocument::new();
    let children = node.children().unwrap_or(&empty);
    let mic = match kdl_integer(children, "mic")? {
        None | Some(8) => MicLen::Octets8,
        Some(4) => MicLen::Octets4,
        Some(12) => MicLen::Octets12,
        Some(16) => MicLen::Octets16,
        Some(other) => return Err(invalid("mic", other, "expected 4, 8, 12 or 16 octets").into()),
    };
    let counter_file = required(kdl_str(children, "counter_file")?, "counter_file")?.into();
    let (pair_keys, index_keys) = parse_arngll_keys(children)?;
    let send_key = kdl_bounded(children, "send_index", "an index a key names", |n| {
        u8::try_from(n).ok().and_then(|i| index_keys.get(&i).map(|key| (i, key.clone())))
    })?;
    Ok(ArngllSecurity { mic, counter_file, pair_keys, index_keys, send_key })
}

/// A `key` node's first argument: an AES-128 key as 32 hexadecimal
/// digits.
fn parse_aes_key(node: &kdl::KdlNode) -> Result<protocol::arngll::security::Key, Invalid> {
    let text = argument(node, "key")?;
    let mut octets = [0u8; 16];
    hex::decode_to_slice(&text, &mut octets)
        .map_err(|_| invalid("key", &text, "an AES-128 key is 32 hexadecimal digits"))?;
    Ok(protocol::arngll::security::Key::new(octets))
}

/// The keys under a port's `security`: each names the peer it is
/// shared with, or the index it is known by, and not both.
#[allow(clippy::type_complexity)]
fn parse_arngll_keys(
    children: &kdl::KdlDocument,
) -> Result<
    (
        std::collections::HashMap<HamAddr, protocol::arngll::security::Key>,
        BTreeMap<u8, protocol::arngll::security::Key>,
    ),
    Invalid,
> {
    let mut pair_keys = std::collections::HashMap::new();
    let mut index_keys = BTreeMap::new();
    for node in nodes_named(children, "key") {
        match (node.get("peer"), node.get("index")) {
            (Some(peer), None) => {
                let peer = string_of("key peer", peer)?;
                let addr = HamAddr::try_from_callsign(&peer)
                    .map_err(|e| invalid("key peer", &peer, e.to_string()))?;
                pair_keys.insert(addr, parse_aes_key(node)?);
            }
            (None, Some(index)) => {
                let index = urf::kdl::integer_of("key index", index)?;
                let index = ranged("key index", index, 0, 255)?;
                index_keys.insert(index, parse_aes_key(node)?);
            }
            _ => {
                return Err(invalid(
                    "key",
                    as_written(node),
                    "a key names a peer= or an index=, and not both",
                ));
            }
        }
    }
    Ok((pair_keys, index_keys))
}

fn parse_port_arngll(doc: &kdl::KdlDocument, medium: &Medium) -> Result<PortArngll, Error> {
    let mut policy = PortArngll::default();
    if let Some(most) = nonzero_u16(doc, "max_frame_size")? {
        policy.largest_packet = most;
    }
    let Some(node) = kdl_node(doc, "arngll") else {
        return Ok(policy);
    };
    let read = || -> Result<PortArngll, Error> {
        let Some(children) = node.children() else {
            return Ok(policy);
        };
        if let Some(d) = kdl_duration(children, "ack_timeout")? {
            policy.retry.ack_timeout = d;
        }
        if let Some(retries) = kdl_integer(children, "retries")? {
            policy.retry.retries = ranged("retries", retries, 0, 255)?;
        }
        if let Some(interval) = nonzero_duration(children, "beacon_interval")? {
            policy.beacon_interval = Some(interval);
        }
        if let Some(protocol) =
            kdl_bounded(children, "protocol", "an integer from 0 to 2097151", |n| {
                u32::try_from(n).ok().filter(|&p| p <= protocol::arngll::beacon::MAX_PROTOCOL)
            })?
        {
            policy.protocol = protocol;
        }
        if let Some(name) = kdl_str(children, "network_name")? {
            let Some(network_name) = protocol::arngll::beacon::NetworkName::new(&name) else {
                return Err(invalid("network_name", name, "at most 16 bytes").into());
            };
            policy.network_name = Some(network_name);
        }
        if let Some(netid) = urf::kdl::kdl_u16(children, "netid")? {
            policy.netid = protocol::arngll::NetworkId::new(netid);
        }
        if let Some(security) = kdl_node(children, "security") {
            policy.security =
                Some(parse_arngll_security(security).map_err(|e| e.under("security"))?);
        }
        if let Some(size) = nonzero_u16(children, "max_frame_size")? {
            let mic = policy.security.as_ref().map(|security| security.mic);
            let header = protocol::arngll::FrameInfo::longest_header(mic);
            let most = medium.longest_arngll_frame() - header;
            if usize::from(size.get()) > most {
                let why = format!("an ARNGLL frame on this port carries at most {most} octets");
                return Err(invalid("max_frame_size", size, why).into());
            }
            policy.largest_packet = size;
        }
        Ok(policy)
    };
    read().map_err(|e| e.under("arngll"))
}

fn parse_port_netrom(doc: &kdl::KdlDocument) -> Result<Option<PortNetrom>, Error> {
    let Some(node) = kdl_node(doc, "netrom") else {
        return Ok(Some(PortNetrom::default()));
    };
    let read = || -> Result<Option<PortNetrom>, Invalid> {
        let mut policy = PortNetrom::default();
        let Some(children) = node.children() else {
            return Ok(Some(policy));
        };
        let enabled = kdl_bool(children, "enabled")?.unwrap_or(true);
        policy.quality = quality(children, "quality")?;
        if let Some(normalize) = kdl_bool(children, "normalize")? {
            policy.normalize = normalize;
        }
        if let Some(word) = kdl_str(children, "broadcast")? {
            policy.broadcast = word
                .parse()
                .map_err(|_| invalid("broadcast", &word, "expected \"all\" or \"own\""))?;
        }
        policy.broadcast_interval = nonzero_duration(children, "broadcast_interval")?;
        Ok(enabled.then_some(policy))
    };
    read().map_err(|e| e.under("netrom").into())
}

fn parse_port_flexnet(doc: &kdl::KdlDocument) -> Result<bool, Invalid> {
    let Some(children) = urf::kdl::kdl_children(doc, "flexnet") else {
        return Ok(false);
    };
    let find_neighbors = kdl_bool(children, "find_neighbors").map_err(|e| e.under("flexnet"))?;
    Ok(find_neighbors.unwrap_or(false))
}

fn parse_ax25_params(
    doc: &kdl::KdlDocument,
    of_node: &NodeConfig,
    medium: &Medium,
) -> Result<Ax25Params, Error> {
    let mut params = Ax25Params::default();
    params.link.retries_restart = of_node.retries_restart;
    params.link.missing_frame_limit = of_node.missing_frame_limit;

    if let Some(t1) = bounded_t1(doc, "t1")? {
        params.link.t1 = t1;
    }
    if let Some(d) = kdl_duration(doc, "t2")? {
        params.link.t2 = d;
    }
    if let Some(d) = kdl_duration(doc, "t3")? {
        params.link.t3 = d;
    }
    if let Some(n2) = bounded_n2(doc, "n2")? {
        params.link.n2 = n2;
    }
    if let Some(v) = kdl_integer(doc, "xid_retries")? {
        params.link.xid_retries = ranged("xid_retries", v, 0, 255)?;
    }
    let framing = match medium {
        Medium::Radio(mode) => Some(mode.framing),
        Medium::Wire { .. } => None,
    };
    params.link.max_info_len = max_frame_size(doc, framing, params.link.max_info_len)?;
    params.paclen = port_paclen(doc, framing, params.link.max_info_len)?;
    // The most a link asks for by default; a v2.2 link may agree to
    // more when it negotiates modulo 128.
    if let Some(window) = kdl_bounded(doc, "window_size", "an integer from 1 to 7", |n| {
        u8::try_from(n).ok().and_then(Mod8Window::new)
    })? {
        params.link.window_size = window;
    }
    if let Some(node) = kdl_node(doc, "kill_timeout") {
        params.kill_timeout = kill_timeout(node)?;
    }
    params.frame_lifetime = nonzero_duration(doc, "frame_lifetime")?;
    if let Some(compression) = kdl_bool(doc, "compression")? {
        params.link.compression = compression;
    }
    params.dama_slave = dama_slave(doc)?;

    validate_ax25_params(&params)?;
    Ok(params)
}

fn dama_slave(doc: &kdl::KdlDocument) -> Result<Option<DamaSlave>, Invalid> {
    let Some(node) = kdl_node(doc, "dama_slave") else {
        return Ok(None);
    };
    let children = block(node, "dama_slave")?;
    let silence =
        nonzero_duration(children, "master_silence").map_err(|e| e.under("dama_slave"))?;
    Ok(Some(DamaSlave { master_silence: silence.unwrap_or(DEFAULT_MASTER_SILENCE) }))
}

fn max_frame_size(
    doc: &kdl::KdlDocument,
    framing: Option<Framing>,
    default: NonZeroU16,
) -> Result<NonZeroU16, Invalid> {
    let bound = framing.and_then(|framing| {
        let most = framing.largest_info(Modulus::Mod128, 0)?;
        Some(FramingBound { framing, most })
    });
    within_framing("max_frame_size", nonzero_u16(doc, "max_frame_size")?, bound, default)
}

fn port_paclen(
    doc: &kdl::KdlDocument,
    framing: Option<Framing>,
    max_frame_size: NonZeroU16,
) -> Result<Range, Invalid> {
    let bound = framing.and_then(|framing| {
        let most = framing.largest_sure_info(Modulus::Mod128, 0)?;
        Some(FramingBound { framing, most })
    });
    let size = |value: &kdl::KdlValue| {
        let size = nonzero_u16_of("paclen", integer_of("paclen", value)?)?;
        if size > max_frame_size {
            let why = format!("must be no more than max_frame_size ({max_frame_size})");
            return Err(invalid("paclen", size, why));
        }
        within_framing("paclen", Some(size), bound, max_frame_size)
    };
    let sizes = kdl_node(doc, "paclen").into_iter().flat_map(arguments).map(size);
    match sizes.collect::<Result<Vec<_>, _>>()?[..] {
        [] => within_framing("paclen", None, bound, max_frame_size).map(Range::up_to),
        [size] => Ok(size.into()),
        [floor, ceiling] => Range::new(floor, ceiling).ok_or_else(|| {
            let why = format!("the floor, {floor}, is above the ceiling, {ceiling}");
            invalid("paclen", format!("{floor} {ceiling}"), why)
        }),
        ref sizes => {
            let written: Vec<String> = sizes.iter().map(ToString::to_string).collect();
            Err(invalid("paclen", written.join(" "), "expected one size, or a floor and a ceiling"))
        }
    }
}

#[derive(Clone, Copy)]
struct FramingBound {
    framing: Framing,
    most: NonZeroU16,
}

fn within_framing(
    field: &str,
    written: Option<NonZeroU16>,
    bound: Option<FramingBound>,
    default: NonZeroU16,
) -> Result<NonZeroU16, Invalid> {
    let Some(FramingBound { framing, most }) = bound else {
        return Ok(written.unwrap_or(default));
    };
    match written {
        Some(len) if len > most => {
            let why =
                format!("{framing} framing is sure to carry at most {most} octets of information");
            Err(invalid(field, len, why))
        }
        Some(len) => Ok(len),
        None => Ok(default.min(most)),
    }
}

/// Domain-level validation of AX.25 parameters.
fn validate_ax25_params(params: &Ax25Params) -> Result<(), Invalid> {
    let t1 = params.link.t1.get();
    if params.link.t2 >= t1 {
        return Err(invalid(
            "t2",
            format!("{}ms", params.link.t2.as_millis()),
            format!("must be less than t1 ({}ms)", t1.as_millis()),
        ));
    }

    Ok(())
}

fn parse_digipeat_n_n(doc: &kdl::KdlDocument) -> Result<Vec<protocol::ax25::n_n::Alias>, Invalid> {
    use protocol::ax25::n_n::Kind;
    let mut aliases: Vec<protocol::ax25::n_n::Alias> = Vec::new();
    for node in doc.nodes() {
        let (field, kind) = match node.name().value() {
            "digipeat_trace" => ("digipeat_trace", Kind::Trace),
            "digipeat_flood" => ("digipeat_flood", Kind::Flood),
            _ => continue,
        };
        let (name, alias) = n_n_alias(node, field, kind)?;
        if aliases.iter().any(|a| a.name() == alias.name()) {
            return Err(invalid(field, name, format!("{} is named twice", alias.name())));
        }
        aliases.push(alias);
    }
    Ok(aliases)
}

fn n_n_alias(
    node: &kdl::KdlNode,
    field: &str,
    kind: protocol::ax25::n_n::Kind,
) -> Result<(String, protocol::ax25::n_n::Alias), Invalid> {
    let name = argument(node, field)?;
    let hops_key = format!("{field} hops");
    let hops = node.get("hops").ok_or_else(|| invalid(&hops_key, "", "expected hops=1..=7"))?;
    let hops = urf::kdl::integer_of(&hops_key, hops)?;
    let honored: u8 = ranged(&hops_key, hops, 1, 7)?;
    let alias = protocol::ax25::n_n::Alias::new(&name, honored, kind).map_err(|e| match e {
        protocol::ax25::n_n::Error::Hops(_) => {
            invalid(&hops_key, hops, "expected an integer from 1 to 7")
        }
        e => invalid(field, &name, e.to_string()),
    })?;
    Ok((name, alias))
}

/// Parse the optional `peers {}` block, which names the AX.25 version
/// a station is taken to speak.
///
/// `auto` negotiates first and is the default for a station with no
/// entry; `v20` opens with SABM and asks nothing; `v20+` opens with
/// SABME and asks nothing, which is what Linux `net/ax25` wants; `v22-`
/// opens with SABME and negotiates once the link is up, which is what
/// Direwolf wants; `v22` negotiates and will not settle for less.
///
/// ```kdl
/// peers {
///     "TM-D710" "v20"
///     "LINUX-1" "v20+"
///     "DW1LNK" "v22-"
///     "NJ7P" "v22"
/// }
/// ```
fn parse_peers(
    doc: &kdl::KdlDocument,
) -> Result<BTreeMap<station::Id, protocol::ax25::Version>, Error> {
    let Some(children) = urf::kdl::kdl_children(doc, "peers") else {
        return Ok(BTreeMap::new());
    };
    let read = || -> Result<_, Invalid> {
        let mut peers = BTreeMap::new();
        for entry in children.nodes() {
            let address = entry.name().value();
            let id = address
                .parse::<station::Id>()
                .map_err(|e| invalid("address", address, e.to_string()))?;
            let version = argument(entry, address)?;
            peers.insert(id, ax25_version(address, &version)?);
        }
        Ok(peers)
    };
    read().map_err(|e| e.under("peers").into())
}

fn ax25_version(field: &str, word: &str) -> Result<protocol::ax25::Version, Invalid> {
    word.parse().map_err(|_| invalid(field, word, "expected v20, v20+, v22, v22-, or auto"))
}

/// The port called `name`, which `field` names.
fn port_named(
    name: &str,
    field: &str,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<port::Num, Invalid> {
    ports.get(name).map(|port| port.number).ok_or_else(|| {
        let known: Vec<String> = ports.keys().map(|n| format!("\"{n}\"")).collect();
        invalid(field, name, format!("no such port; the ports are {}", known.join(", ")))
    })
}

/// The `rose` block: `address`, `route "<prefix>" via="CALL" port=N`
/// lines (the mask is the prefix's digits unless `mask=` says), the
/// call's timers in seconds (`t1`, `t2`, `t3`, `hold_back`, `idle`)
/// and `window`, `paclen`, `out_of_order`, `coverage`,
/// `user_access`, `user_port` and `user_link_resets`.
fn parse_rose(
    doc: &kdl::KdlDocument,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<Option<RoseConfig>, Error> {
    let Some(node) = kdl_node(doc, "rose") else {
        return Ok(None);
    };
    let children = block(node, "rose")?;
    let read = || -> Result<RoseConfig, Invalid> {
        Ok(RoseConfig {
            params: parse_rose_params(children)?,
            out_of_order: parse_out_of_order(children)?,
            user_access: parse_user_access(children, ports)?,
        })
    };
    read().map(Some).map_err(|e| e.under("rose").into())
}

fn parse_flexnet(
    doc: &kdl::KdlDocument,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<Option<FlexnetConfig>, Error> {
    if let Some(node) = kdl_node(doc, "flexnet") {
        let children = block(node, "flexnet")?;
        let read = || -> Result<FlexnetConfig, Invalid> {
            let version = kdl_str(children, "version")?;
            let version = version.map(|word| ax25_version("version", &word)).transpose()?;
            Ok(FlexnetConfig { version })
        };
        return read().map(Some).map_err(|e| e.under("flexnet").into());
    }
    if let Some(port) = ports.values().find(|port| port.find_flexnet_neighbors) {
        let why = "the file has no flexnet block, so packetd does no FlexNet";
        let refused = invalid("flexnet find_neighbors", "#true", why);
        return Err(refused.under(&format!("port \"{}\"", port.name)).into());
    }
    Ok(None)
}

fn parse_user_access(
    children: &kdl::KdlDocument,
    ports: &BTreeMap<port::Name, PortConfig>,
) -> Result<Option<UserAccess>, Invalid> {
    let port = kdl_str(children, "user_port")?;
    let link_resets = kdl_bool(children, "user_link_resets")?;
    if kdl_bool(children, "user_access")?.unwrap_or(true) {
        let port = port.map(|name| port_named(&name, "user_port", ports)).transpose()?;
        return Ok(Some(UserAccess { port, link_resets: link_resets.unwrap_or(true) }));
    }
    if let Some(name) = port {
        return Err(invalid(
            "user_port",
            name,
            "user_access #false leaves ROSE users to a client, \
             and packetd puts no call through to one",
        ));
    }
    if let Some(link_resets) = link_resets {
        return Err(invalid(
            "user_link_resets",
            format!("#{link_resets}"),
            "user_access #false leaves ROSE users to a client, \
             and packetd resets no link of theirs",
        ));
    }
    Ok(None)
}

/// How long a ROSE neighbor that cannot be reached is out of order:
/// one to ten minutes, as Linux's `link_fail_timeout` bounds it, and
/// two when unset, its default.
fn parse_out_of_order(children: &kdl::KdlDocument) -> Result<Duration, Invalid> {
    let Some(period) = kdl_duration(children, "out_of_order")? else {
        return Ok(OUT_OF_ORDER);
    };
    if (60..=600).contains(&period.as_secs()) {
        return Ok(period);
    }
    Err(invalid("out_of_order", format!("{}s", period.as_secs()), "expected 60 to 600 seconds"))
}

/// The ROSE timers, window and paclen: the defaults, with whatever the
/// operator set.
fn parse_rose_params(
    children: &kdl::KdlDocument,
) -> Result<protocol::rose::state::Params, Invalid> {
    let mut params = protocol::rose::state::Params::default();
    let secs = |field: &str, into: &mut Duration| -> Result<(), Invalid> {
        if let Some(d) = kdl_duration(children, field)? {
            *into = d;
        }
        Ok(())
    };
    secs("t1", &mut params.t1)?;
    secs("t2", &mut params.t2)?;
    secs("t3", &mut params.t3)?;
    secs("hold_back", &mut params.hold_back)?;
    if let Some(idle) = kdl_duration(children, "idle")? {
        params.idle = (!idle.is_zero()).then_some(idle);
    }
    parse_rose_window_and_paclen(children, params)
}

fn parse_rose_window_and_paclen(
    children: &kdl::KdlDocument,
    mut params: protocol::rose::state::Params,
) -> Result<protocol::rose::state::Params, Invalid> {
    if let Some(window) = kdl_bounded(children, "window", "an integer from 1 to 7", |n| {
        u8::try_from(n).ok().and_then(protocol::rose::state::Window::new)
    })? {
        params.window = window;
    }
    let longest = urf::packet::wire::LARGEST_PACKET;
    let range = format!("an integer from 1 to {longest}");
    if let Some(paclen) = kdl_bounded(children, "paclen", &range, |n| {
        if n > i128::from(longest) {
            return None;
        }
        usize::try_from(n).ok().and_then(NonZeroUsize::new)
    })? {
        params.paclen = paclen;
    }
    params.reset_limit = nonzero_u8(children, "reset_limit")?;
    Ok(params)
}

fn parse_netrom(doc: &kdl::KdlDocument) -> Result<Option<NetromConfig>, Error> {
    let Some(node) = kdl_node(doc, "netrom") else {
        return Ok(None);
    };
    let children = block(node, "netrom")?;
    let read = || -> Result<NetromConfig, Error> {
        let u8_of = |field: &str| -> Result<u8, Error> {
            required(kdl_integer(children, field)?, field)
                .and_then(|n| Ok(ranged(field, n, 0, 255)?))
        };
        Ok(NetromConfig {
            quality: required_field(children, "quality", quality)?,
            broadcast_interval: required_field(children, "broadcast_interval", nonzero_duration)?,
            ttl: u8_of("ttl")?,
            min_quality: u8_of("min_quality")?,
            max_destinations: required_field(children, "max_destinations", nonzero_u16)?,
            obsolescence_init: required_field(children, "obsolescence_init", nonzero_u8)?,
            window: required(
                kdl_bounded(children, "window_size", "an integer from 1 to 127", |n| {
                    u8::try_from(n).ok().and_then(Window::new)
                })?,
                "window_size",
            )?,
            paclen: nonzero_u16(children, "paclen")?.unwrap_or(DEFAULT_PACLEN),
            n2: kdl_integer(children, "n2")?
                .map(|n| ranged("n2", n, 0, 255))
                .transpose()?
                .unwrap_or(5),
            ack_delay: kdl_duration(children, "ack_delay")?.unwrap_or(Duration::from_secs(1)),
            inp3: kdl_node(children, "inp3")
                .map(|inp3| parse_inp3(inp3).map_err(|e| e.under("inp3")))
                .transpose()?,
        })
    };
    read().map(Some).map_err(|e| e.under("netrom"))
}

/// The `inp3` block under `netrom`: the defaults, with whatever the
/// operator set.
fn parse_inp3(node: &kdl::KdlNode) -> Result<Inp3Config, Invalid> {
    let mut inp3 = Inp3Config::default();
    let Some(block) = node.children() else {
        return Ok(inp3);
    };
    let secs = |field: &str, into: &mut Duration| -> Result<(), Invalid> {
        if let Some(d) = kdl_duration(block, field)? {
            *into = d;
        }
        Ok(())
    };
    if let Some(v) = kdl_integer(block, "max_hops")? {
        inp3.max_hops = ranged("max_hops", v, 0, 255)?;
    }
    secs("max_rtt", &mut inp3.max_rtt)?;
    secs("rtt_interval", &mut inp3.rtt_interval)?;
    secs("rtt_timeout", &mut inp3.rtt_timeout)?;
    if let Some(v) = kdl_integer(block, "rtt_retries")? {
        inp3.rtt_retries = ranged("rtt_retries", v, 0, 255)?;
    }
    inp3.negative_delay = nonzero_duration(block, "negative_delay")?.unwrap_or(inp3.negative_delay);
    inp3.positive_delay = nonzero_duration(block, "positive_delay")?.unwrap_or(inp3.positive_delay);
    inp3.rif_interval = nonzero_duration(block, "rif_interval")?.unwrap_or(inp3.rif_interval);
    Ok(inp3)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

#[cfg(test)]
mod name_tests;
