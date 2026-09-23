//! Per-port thread event loop.
//!
//! Each radio port runs in its own OS thread with a synchronous
//! crossbeam `select!` loop.  The port is a thin dispatcher: it
//! classifies received frames and routes them to link threads via
//! the [`switch::Handle`], and transmits outbound bytes from link
//! threads to the modem.
//!
//! Design: [architecture](../../docs/design/ax25-netrom-architecture.md)

use std::collections::BTreeMap;
use std::num::{NonZeroU16, NonZeroU32, NonZeroUsize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use lru::LruCache;
use tracing::{info, warn};

use protocol::ax25::state::NegotiatedParams;
use protocol::hamaddr::HamAddr;
use protocol::station;

use crate::config::{Framing, Medium, Modulation, PortArngll, PortConfig};
use crate::modem_adapter::{PortHandle, TransmitRequest};
use crate::switch;

/// A port number.
///
/// This is the number an operator types and a node's PORTS command
/// lists, not an index: ports are numbered from one, and there is no
/// port zero.  Saying that in the type keeps the session interface's
/// conversion total -- the daemon on the other side of it also refuses
/// a port zero, and the two disagreeing about that is exactly the bug
/// this type prevents.
///
/// Ports also have human-readable names from config; routing uses the
/// number for a lightweight hot-path lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Id(pub(crate) NonZeroU16);

impl Id {
    /// The port numbered `n`, or `None` if `n` is zero.
    pub(crate) const fn new(n: u16) -> Option<Self> {
        match NonZeroU16::new(n) {
            Some(n) => Some(Self(n)),
            None => None,
        }
    }
}

/// The loopback: where a call to an address this station answers at is
/// served, rather than being put on the air.
///
/// A port number like any other, so a session that arrived this way
/// says where it came from and a listener can name it in the ports it
/// answers on.  It has no [`Mac`]: there is no modem, no channel and
/// nothing to transmit on, and the switch's accessors know it by name
/// instead.
pub(crate) const LOCAL: Id = Id(NonZeroU16::MAX);

/// What the loopback is called, in `PORTS` and wherever a port is
/// named.
pub(crate) const LOCAL_NAME: &str = "LOCAL";

/// The highest number a configured port may take.
///
/// One below [`LOCAL`], so the loopback's number is reserved by
/// construction: a configuration cannot produce it, and nothing has to
/// check that it did not.
pub(crate) const HIGHEST: u16 = u16::MAX - 1;

/// The port numbered `n`, for a number known not to be zero.
///
/// A zero panics.  Where the compiler evaluates the call -- a const
/// context -- that panic is a compile error; anywhere else it is the
/// test failing at the call, which is the point either way.
#[cfg(test)]
pub(crate) const fn num(n: u16) -> Id {
    match Id::new(n) {
        Some(id) => id,
        None => panic!("ports are numbered from one"),
    }
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A port as the session interface reports it: its number, the
/// operator's name for it, the callsign it answers on, and the modem
/// and channel it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Description {
    pub(crate) id: Id,
    pub(crate) name: Name,
    pub(crate) station: station::Id,
    pub(crate) modem: crate::config::ModemName,
    pub(crate) channel: crate::config::ChannelName,
}

/// A name the operator gave something, shared by reference count so
/// a log field or metrics label is a clone of it, not a copy of the
/// text.
macro_rules! shared_name {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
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
pub(crate) use shared_name;

shared_name!(
    Name,
    "A port's name, as the operator gave it and as its log lines and metrics say it."
);

impl Name {
    /// The name as a metrics label carries it.
    pub(crate) fn shared(&self) -> Arc<str> {
        Arc::clone(&self.0)
    }

    /// The name a port not in the table goes by: its number is all
    /// that is known of it.
    pub(crate) fn of_unknown(id: Id) -> Self {
        Self::from(format!("port-{id}"))
    }
}

/// The port's typed face to upper layers.
///
/// Holds immutable port identity, configuration, and a hidden transmit
/// channel.  The switch holds `Arc<Mac>` per port — upper layers call
/// methods on Mac rather than sending on channels directly.
pub(crate) struct Mac {
    name: Name,
    /// The modem the port is on, by its name in the modem table.
    modem: crate::config::ModemName,
    /// The channel of that modem.
    channel: crate::config::ChannelName,
    /// Our AX.25 station ID on this port.
    local_id: station::Id,
    /// Our ARNGLL addresses.
    hamaddrs: Vec<HamAddr>,
    /// Digipeat aliases for this port.
    digipeat_ids: Vec<station::Id>,
    /// The port a frame this one digipeats leaves by, when the
    /// operator said it is another.
    digipeat_to: Option<Id>,
    /// Default negotiated params for new links.
    default_params: NegotiatedParams,
    /// Physical link baud rate.
    baud_rate: NonZeroU32,
    /// How long the medium may hold a copy of a frame, when it may.
    frame_lifetime: Option<Duration>,
    /// Kill timer duration for new links.
    kill_timeout: Option<Duration>,
    /// Per-peer version overrides.
    peer_versions: BTreeMap<station::Id, protocol::ax25::Version>,
    /// Transmit channel (hidden — use [`Mac::transmit`]).
    tx: crossbeam_channel::Sender<Bytes>,
    /// Current DCD state for this port.  Updated by the modem adapter's
    /// DCD watch loop.  Read by link threads to pause T1.
    dcd: std::sync::atomic::AtomicBool,
    /// How ARNGLL frames sent on this port are acknowledged.
    arngll: PortArngll,
    /// When the port's ARNGLL beacons go, and what they say.
    beacons: crate::beacon::Beacons,
    /// Whether the port is a DAMA slave.
    dama_slave: bool,
    /// The keys and frame counters ARNGLL frames on this port are
    /// sealed and heard with, when the port is secured.
    security: Option<crate::security::Port>,
}

impl Mac {
    /// Construct a Mac from port configuration.
    ///
    /// Derives identity and link parameters from `config`.  The port
    /// callsign overrides `node_id` when present, and the port's
    /// hamaddr `node_hamaddr`.
    ///
    /// Fails when the port is secured and its frame counter cannot be
    /// read or reserved.
    pub(crate) fn from_config(
        config: &PortConfig,
        node_id: station::Id,
        node_hamaddr: HamAddr,
        peer_versions: BTreeMap<station::Id, protocol::ax25::Version>,
        tx: crossbeam_channel::Sender<Bytes>,
    ) -> std::io::Result<Self> {
        Ok(Self {
            name: config.name.clone(),
            modem: config.modem.clone(),
            channel: config.channel.clone(),
            local_id: config.callsign.unwrap_or(node_id),
            hamaddrs: vec![config.hamaddr.unwrap_or(node_hamaddr)],
            digipeat_ids: config.digipeat_aliases.clone(),
            digipeat_to: config.digipeat_to,
            default_params: NegotiatedParams::from(config.ax25.link),
            baud_rate: config.medium.rate(),
            kill_timeout: config.ax25.kill_timeout,
            frame_lifetime: config.ax25.frame_lifetime,
            peer_versions,
            tx,
            dcd: std::sync::atomic::AtomicBool::new(false),
            beacons: crate::beacon::Beacons::new(&config.arngll, Instant::now()),
            arngll: config.arngll.clone(),
            dama_slave: config.ax25.dama_slave,
            security: config
                .arngll
                .security
                .clone()
                .map(crate::security::Port::start)
                .transpose()?,
        })
    }

    /// A Mac on modem `tw`, channel `2m`, at 1200 baud with a 600 s
    /// kill timeout and v2.0 defaults, for tests; what a test varies
    /// it sets with the `with_` methods.
    #[cfg(test)]
    pub(crate) fn for_tests(
        name: &str,
        local_id: station::Id,
        tx: crossbeam_channel::Sender<Bytes>,
    ) -> Self {
        Self {
            name: name.into(),
            modem: "tw".into(),
            channel: "2m".into(),
            local_id,
            hamaddrs: Vec::new(),
            digipeat_ids: Vec::new(),
            digipeat_to: None,
            default_params: NegotiatedParams::v2_0_defaults(),
            baud_rate: NonZeroU32::new(1200).unwrap(),
            kill_timeout: Some(Duration::from_secs(600)),
            frame_lifetime: None,
            peer_versions: BTreeMap::new(),
            tx,
            dcd: std::sync::atomic::AtomicBool::new(false),
            beacons: crate::beacon::Beacons::new(&PortArngll::default(), Instant::now()),
            arngll: PortArngll::default(),
            dama_slave: false,
            security: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_hamaddrs(mut self, hamaddrs: Vec<HamAddr>) -> Self {
        self.hamaddrs = hamaddrs;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_digipeat(mut self, ids: Vec<station::Id>, to: Option<Id>) -> Self {
        self.digipeat_ids = ids;
        self.digipeat_to = to;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_params(mut self, params: NegotiatedParams) -> Self {
        self.default_params = params;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_kill_timeout(mut self, kill_timeout: Option<Duration>) -> Self {
        self.kill_timeout = kill_timeout;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_peer_versions(
        mut self,
        peer_versions: BTreeMap<station::Id, protocol::ax25::Version>,
    ) -> Self {
        self.peer_versions = peer_versions;
        self
    }

    /// The same Mac, doing ARNGLL as `arngll` says (for tests).
    #[cfg(test)]
    pub(crate) fn with_arngll(self, arngll: PortArngll) -> Self {
        Self {
            beacons: crate::beacon::Beacons::new(&arngll, Instant::now()),
            arngll,
            ..self
        }
    }

    /// The same Mac, on a port that is a DAMA slave (for tests).
    #[cfg(test)]
    pub(crate) fn with_dama_slave(mut self) -> Self {
        self.dama_slave = true;
        self
    }

    /// Whether the port is a DAMA slave: a master coordinates the
    /// channel and a link sends only when polled (ukza-aqi.23).
    pub(crate) fn dama_slave(&self) -> bool {
        self.dama_slave
    }

    /// The same Mac, secured as `security` says (for tests).
    #[cfg(test)]
    pub(crate) fn with_security(self, security: crate::security::Port) -> Self {
        Self {
            security: Some(security),
            ..self
        }
    }

    /// An ARNGLL frame this port sends: `payload` in the frame `info`
    /// says, sealed when the port is secured.
    pub(crate) fn arngll_frame(
        &self,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
    ) -> Result<Bytes, crate::security::NotSent> {
        match &self.security {
            Some(security) => security.seal(info, payload).map(Bytes::from),
            None => Ok(info.clone().with_security(None).to_vec(payload).into()),
        }
    }

    /// The payload of `raw`, an ARNGLL frame heard on this port and
    /// parsed as `info` and `payload`: opened and fresh when the port
    /// is secured, and unsecured when it is not.
    pub(crate) fn hear_arngll<'a>(
        &self,
        info: &protocol::arngll::FrameInfo,
        payload: &'a [u8],
        raw: &[u8],
    ) -> Result<std::borrow::Cow<'a, [u8]>, crate::security::NotHeard> {
        match &self.security {
            Some(security) => security.hear(info, payload, raw),
            None if info.security().is_some() => Err(crate::security::NotHeard::NoKey),
            None => Ok(std::borrow::Cow::Borrowed(payload)),
        }
    }

    /// A nonce to ask `peer` for a beacon with, when this port is
    /// secured; an unsecured port keeps no counters to repair.
    pub(crate) fn ask_for_beacon(
        &self,
        peer: HamAddr,
        now: Instant,
    ) -> Option<protocol::arngll::beacon::Nonce> {
        Some(self.security.as_ref()?.ask(peer, now))
    }

    /// How ARNGLL frames sent on this port are acknowledged.
    pub(crate) fn arngll(&self) -> &PortArngll {
        &self.arngll
    }

    /// When the port's ARNGLL beacons go.
    pub(crate) fn beacons(&self) -> &crate::beacon::Beacons {
        &self.beacons
    }

    /// The port's first HAM-64 address, the one its beacons are from.
    pub(crate) fn hamaddr(&self) -> HamAddr {
        self.hamaddrs[0]
    }

    /// Transmit raw bytes on this port.
    pub(crate) fn transmit(&self, bytes: Bytes) {
        if let Err(e) = self.tx.try_send(bytes) {
            tracing::warn!(port = %self.name, "port transmit channel full: {e}");
        }
    }

    /// Whether DCD (carrier detect) is currently active on this port.
    pub(crate) fn dcd(&self) -> bool {
        self.dcd.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Set DCD state.  Called by the DCD watch loop.
    pub(crate) fn set_dcd(&self, active: bool) {
        self.dcd.store(active, std::sync::atomic::Ordering::Relaxed);
    }

    /// The port's name.
    pub(crate) fn name(&self) -> &Name {
        &self.name
    }

    /// The port as `Ports` reports it.
    pub(crate) fn description(&self, id: Id) -> Description {
        Description {
            id,
            name: self.name.clone(),
            station: self.local_id,
            modem: self.modem.clone(),
            channel: self.channel.clone(),
        }
    }

    /// Our AX.25 station ID on this port.
    pub(crate) fn local_id(&self) -> station::Id {
        self.local_id
    }

    /// Our ARNGLL addresses.
    pub(crate) fn hamaddrs(&self) -> &[HamAddr] {
        &self.hamaddrs
    }

    /// Digipeat aliases for this port.
    pub(crate) fn digipeat_ids(&self) -> &[station::Id] {
        &self.digipeat_ids
    }

    /// The port a frame this one digipeats leaves by, when the
    /// operator said it is another: a station between two radios
    /// repeats from one to the other.
    pub(crate) fn digipeat_to(&self) -> Option<Id> {
        self.digipeat_to
    }

    /// Default negotiated params for new links.
    pub(crate) fn default_params(&self) -> &NegotiatedParams {
        &self.default_params
    }

    /// Physical link baud rate.
    pub(crate) fn baud_rate(&self) -> NonZeroU32 {
        self.baud_rate
    }

    /// Kill timer duration.
    /// How long the port's medium may hold a copy of a frame, when it
    /// may duplicate or reorder them.
    pub(crate) fn frame_lifetime(&self) -> Option<Duration> {
        self.frame_lifetime
    }

    /// How long a link may go without user data before it is
    /// disconnected; none, for as long as it likes.
    pub(crate) fn kill_timeout(&self) -> Option<Duration> {
        self.kill_timeout
    }

    /// Per-peer version overrides.
    pub(crate) fn peer_versions(&self) -> &BTreeMap<station::Id, protocol::ax25::Version> {
        &self.peer_versions
    }
}

/// Port-side connection to the switch: the shared routing table and
/// a channel for receiving frames from link threads to transmit.
pub(crate) struct SwitchPort {
    pub(crate) switch: switch::Handle,
    pub(crate) port_rx: crossbeam_channel::Receiver<Bytes>,
}

/// Per-port thread state.
///
/// The port is a thin I/O wrapper: modem handle, switch connection,
/// and shutdown flag.  All identity and link parameters live on the
/// [`Mac`], which the port owns and shares with the switch.
pub(crate) struct Port {
    /// Opaque port identifier for switch routing.
    port_id: Id,
    /// MAC sublayer — port identity, link params, transmit channel.
    mac: Arc<Mac>,
    /// Modem communication channels.
    handle: PortHandle,
    /// How the port transmits to a station it has not heard, or for
    /// whatever a heard station's modem left unsaid: the radio's
    /// modulation and framing, or none on a wire.
    transmission: Option<(Modulation, Framing)>,
    /// Shared routing table for frame dispatch.
    switch: switch::Handle,
    /// Frames from link threads to transmit on the modem.
    port_rx: crossbeam_channel::Receiver<Bytes>,
    /// Shutdown flag (set by signal handler).
    shutdown: Arc<AtomicBool>,
    /// How each station was last heard on this port, so that a frame
    /// to it goes out the same way; the station heard longest ago is
    /// forgotten when the memory is full.
    heard: LruCache<station::Id, Heard>,
}

/// How a station was last heard: the modulation and framing the
/// modem reported, unknown where it did not say.
struct Heard {
    modulation: crate::modem::Modulation,
    framing: crate::modem::Framing,
}

/// How often to check the shutdown flag when the select loop is idle.
const SHUTDOWN_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// How many stations a port remembers hearing, and how.
const HEARD_STATIONS: NonZeroUsize = NonZeroUsize::new(256).unwrap();

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

impl From<Modulation> for crate::modem::Modulation {
    fn from(m: Modulation) -> Self {
        match m {
            Modulation::Afsk1200 => Self::Afsk1200,
            Modulation::G3ruh9600 => Self::G3ruh9600,
            Modulation::Qpsk => Self::Qpsk,
            Modulation::Oqpsk => Self::Oqpsk,
        }
    }
}

impl From<Framing> for crate::modem::Framing {
    fn from(f: Framing) -> Self {
        match f {
            Framing::Hdlc => Self::Hdlc,
            Framing::Fx25 => Self::Fx25,
            Framing::Il2p => Self::Il2p,
            Framing::Ieee802154 => Self::Ieee802154,
        }
    }
}

/// What a transmission on `medium` asks its modem for: the radio's
/// modulation and framing, or neither on a wire, which has none.
fn transmission(medium: &Medium) -> Option<(Modulation, Framing)> {
    match medium {
        Medium::Radio {
            modulation,
            framing,
        } => Some((*modulation, *framing)),
        Medium::Wire { .. } => None,
    }
}

impl Port {
    /// Create a new port thread state.
    ///
    /// The port takes ownership of the [`Mac`] (via `Arc`) which holds
    /// all identity and link parameters.  The same `Arc<Mac>` is shared
    /// with the switch for frame routing.
    pub(crate) fn new(
        port_id: Id,
        mac: Arc<Mac>,
        config: &PortConfig,
        handle: PortHandle,
        shutdown: Arc<AtomicBool>,
        switch_port: SwitchPort,
    ) -> Self {
        Self {
            port_id,
            mac,
            handle,
            transmission: transmission(&config.medium),
            switch: switch_port.switch,
            port_rx: switch_port.port_rx,
            shutdown,
            heard: LruCache::new(HEARD_STATIONS),
        }
    }

    /// Remember how `frame` was heard, by the station it is from.
    ///
    /// A modem that says nothing of how it heard the frame leaves the
    /// memory alone; a frame that is not AX.25 has no station to
    /// remember.  The oldest station is forgotten when the memory is
    /// full.
    fn note_heard(&mut self, frame: &crate::modem::Frame) {
        let (modulation, framing) = (frame.modulation(), frame.framing());
        if modulation == crate::modem::Modulation::Unknown
            && framing == crate::modem::Framing::Unknown
        {
            return;
        }
        let Ok(addressed) = protocol::ax25::Addressed::parse(&frame.payload) else {
            return;
        };
        self.heard.put(
            *addressed.src_id(),
            Heard {
                modulation,
                framing,
            },
        );
    }

    /// How to send `bytes`: the way the station it is addressed to
    /// was last heard, and the port's own choice for whatever that
    /// left unsaid or for a station never heard.
    fn how_to_send(&self, bytes: &[u8]) -> (crate::modem::Modulation, crate::modem::Framing) {
        use crate::modem::{Framing as Wire, Modulation as Mod};
        let heard = protocol::ax25::Addressed::parse(bytes)
            .ok()
            .and_then(|addressed| self.heard.peek(addressed.dst_id()));
        let (modulation, framing) = self
            .transmission
            .map_or((Mod::Unknown, Wire::Unknown), |(modulation, framing)| {
                (modulation.into(), framing.into())
            });
        match heard {
            Some(h) => (
                if h.modulation == Mod::Unknown {
                    modulation
                } else {
                    h.modulation
                },
                if h.framing == Wire::Unknown {
                    framing
                } else {
                    h.framing
                },
            ),
            None => (modulation, framing),
        }
    }
}

// ---------------------------------------------------------------------------
// Event loop
// ---------------------------------------------------------------------------

impl Port {
    /// Run the port event loop (blocks until modem channel disconnects or
    /// shutdown is signaled).
    pub(crate) fn run(&mut self) {
        info!(port = %self.mac.name(), "port thread started");
        loop {
            let idle = self
                .mac
                .beacons()
                .until_due(Instant::now())
                .map_or(SHUTDOWN_CHECK_INTERVAL, |until| {
                    until.min(SHUTDOWN_CHECK_INTERVAL)
                });
            crossbeam_channel::select! {
                recv(self.handle.rx) -> result => {
                    if let Ok(frame) = result {
                        self.note_heard(&frame);
                        self.switch.route_frame(self.port_id, &frame.payload);
                    } else {
                        info!(port = %self.mac.name(), "modem channel disconnected");
                        break;
                    }
                }
                recv(self.port_rx) -> result => {
                    match result {
                        Ok(bytes) => self.transmit_to_modem(bytes),
                        Err(_) => break, // switch shut down
                    }
                }
                recv(self.handle.dcd_rx) -> result => {
                    if let Ok(active) = result {
                        self.mac.set_dcd(active);
                    }
                }
                default(idle) => {}
            }
            if let Some((beacon, says)) = self.mac.beacons().due(Instant::now(), self.mac.hamaddr())
            {
                match self.mac.arngll_frame(&beacon, &says) {
                    Ok(frame) => self.switch.transmit_on_port(self.port_id, frame),
                    Err(refused) => {
                        warn!(port = %self.mac.name(), %refused, "ARNGLL: beacon not sent");
                    }
                }
            }
            if self.shutdown.load(Ordering::Relaxed) {
                // Graceful shutdown is now handled by link threads.
                break;
            }
        }
    }

    /// Wrap raw bytes in a TransmitRequest and send to the modem,
    /// the way the station they are addressed to was last heard.
    fn transmit_to_modem(&self, bytes: Bytes) {
        crate::metrics::record_frame_transmitted(self.mac.name());
        let (modulation, framing) = self.how_to_send(&bytes);
        let req = TransmitRequest {
            modulation,
            framing,
            payload: bytes,
        };
        if let Err(e) = self.handle.tx.try_send(req) {
            warn!(port = %self.mac.name(), error = %e, "modem transmit channel full or disconnected");
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ax25::Modulus;
    use protocol::ax25::state::WindowSize;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use crate::config::Ax25Params;

    use protocol::ax25::frame::UnnumberedKind;
    use protocol::station;

    // -- port::Id --

    #[test]
    fn port_id_display() {
        let id = super::num(42);
        assert_eq!(format!("{id}"), "42");
    }

    #[test]
    fn port_id_copy_eq_ord() {
        let a = super::num(1);
        let b = super::num(2);
        let a2 = a; // Copy
        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert!(a < b);
    }

    #[test]
    fn port_id_btree_key() {
        let mut map = BTreeMap::new();
        map.insert(super::num(1), "vhf");
        map.insert(super::num(2), "uhf");
        assert_eq!(map[&super::num(1)], "vhf");
        assert_eq!(map[&super::num(2)], "uhf");
    }

    fn test_id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    fn ham(s: &str) -> HamAddr {
        HamAddr::try_from_callsign(s).unwrap()
    }

    /// A port thread running as `config` says, as VK3XX.
    struct Running {
        heard: crossbeam_channel::Sender<crate::modem::Frame>,
        given: tokio::sync::mpsc::Receiver<TransmitRequest>,
        shutdown: Arc<AtomicBool>,
        thread: std::thread::JoinHandle<()>,
    }

    impl Running {
        fn start(config: &PortConfig) -> Self {
            let (heard, in_rx) = crossbeam_channel::unbounded();
            let (out_tx, given) = tokio::sync::mpsc::channel(16);
            let (port_tx, port_rx) = crossbeam_channel::unbounded();
            let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
            let mac = Arc::new(
                Mac::from_config(
                    config,
                    test_id("VK3XX"),
                    ham("VK3XX"),
                    BTreeMap::new(),
                    port_tx,
                )
                .unwrap(),
            );
            let mut ports = BTreeMap::new();
            ports.insert(num(1), Arc::clone(&mac));
            let switch = switch::Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);
            let shutdown = Arc::new(AtomicBool::new(false));
            let mut port = Port::new(
                num(1),
                mac,
                config,
                PortHandle {
                    rx: in_rx,
                    tx: out_tx,
                    dcd_rx: crossbeam_channel::bounded(1).1,
                },
                Arc::clone(&shutdown),
                SwitchPort { switch, port_rx },
            );
            let thread = std::thread::spawn(move || port.run());
            Self {
                heard,
                given,
                shutdown,
                thread,
            }
        }

        /// What the modem is given next, waited for a while.
        fn next_given(&mut self) -> Option<TransmitRequest> {
            testkit::polled(Duration::from_secs(2), || self.given.try_recv().ok())
        }

        fn stop(self) {
            self.shutdown.store(true, Ordering::Relaxed);
            drop(self.heard);
            self.thread.join().unwrap();
        }
    }

    #[test]
    fn a_port_that_beacons_sends_one_when_it_is_due_and_answers_a_request() {
        let mut config = test_port_config("vhf", None);
        config.arngll.beacon_interval = Some(Duration::from_millis(50));
        config.arngll.protocol = 90;
        let mut running = Running::start(&config);

        // The periodic beacon, from the port's address to all nodes.
        let sent = running.next_given().expect("a beacon");
        let (frame, payload) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
        assert_eq!(frame.frame_type(), protocol::arngll::FrameType::Beacon);
        assert_eq!(frame.src(), ham("VK3XX"));
        assert_eq!(frame.dst(), HamAddr::BROADCAST);
        assert_eq!(
            protocol::arngll::beacon::Beacon::parse(payload)
                .unwrap()
                .protocol,
            90
        );

        // A request to us, off the air: answered with the nonce.
        let nonce = protocol::arngll::beacon::Nonce::new(&[7, 7, 7]).unwrap();
        let request = protocol::arngll::FrameInfo::data(ham("VK3XX"), ham("N7LEM"), None)
            .as_type(protocol::arngll::FrameType::MacCommand)
            .to_vec(
                &protocol::arngll::beacon::MacCommand::BeaconRequest {
                    nonce: Some(nonce.clone()),
                }
                .encode(),
            );
        running
            .heard
            .send(crate::modem::Frame {
                channel: "ch".into(),
                payload: request.into(),
                ..Default::default()
            })
            .unwrap();
        let answered = loop {
            let sent = running.next_given().expect("the answer");
            let (_, payload) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
            let beacon = protocol::arngll::beacon::Beacon::parse(payload).unwrap();
            if beacon.nonce.is_some() {
                break beacon;
            }
        };
        assert_eq!(answered.nonce, Some(nonce));
        running.stop();
    }

    #[test]
    fn a_secured_port_seals_its_beacons_with_the_key_it_sends_by() {
        let dir = tempfile::tempdir().unwrap();
        let key = protocol::arngll::security::Key::new(*b"the index key #1");
        let mut config = test_port_config("vhf", None);
        config.arngll.beacon_interval = Some(Duration::from_millis(50));
        config.arngll.security = Some(
            crate::config::ArngllSecurity::keyless(dir.path().join("vhf.counter"))
                .sending_by(1, key.clone()),
        );
        let mut running = Running::start(&config);

        let sent = running.next_given().expect("a beacon");
        let (frame, payload) = protocol::arngll::FrameInfo::parse(&sent.payload).unwrap();
        assert_eq!(
            (
                frame.frame_type(),
                frame.security().map(|s| (s.key(), s.counter()))
            ),
            (
                protocol::arngll::FrameType::Beacon,
                Some((protocol::arngll::KeyId::Index(1), 0))
            )
        );
        assert_eq!(
            protocol::arngll::security::open(&key, &sent.payload),
            Ok((frame, payload.to_vec()))
        );
        running.stop();
    }

    #[test]
    fn a_port_with_its_own_hamaddr_answers_on_it_and_one_without_on_the_nodes() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut config = test_port_config("uhf", None);
        config.hamaddr = Some(ham("VK3XX-2"));
        let mac =
            Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
        assert_eq!(mac.hamaddrs(), &[ham("VK3XX-2")]);
        assert_eq!(mac.hamaddr(), ham("VK3XX-2"));

        let (tx, _rx) = crossbeam_channel::unbounded();
        let config = test_port_config("vhf", None);
        let mac =
            Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
        assert_eq!(mac.hamaddrs(), &[ham("VK3XX")]);
    }

    // -- Mac::from_config --

    fn test_port_config(name: &str, callsign: Option<&str>) -> PortConfig {
        PortConfig {
            digipeat_to: None,
            name: name.into(),
            number: num(1),
            modem: "tw".into(),
            channel: "ch".into(),
            callsign: callsign.map(test_id),
            hamaddr: None,
            medium: Medium::Radio {
                modulation: Modulation::Afsk1200,
                framing: Framing::Hdlc,
            },
            ax25: Ax25Params::default(),
            digipeat_aliases: vec![test_id("RELAY")],
            netrom: crate::config::PortNetrom::default(),
            arngll: crate::config::PortArngll::default(),
        }
    }

    #[test]
    fn mac_from_config_derives_fields() {
        let config = test_port_config("vhf", Some("VK3XX-1"));
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mac =
            Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
        assert_eq!(mac.name(), "vhf");
        // Port callsign overrides node_id.
        assert_eq!(mac.local_id(), test_id("VK3XX-1"));
        assert_eq!(mac.digipeat_ids(), &[test_id("RELAY")]);
        assert_eq!(mac.baud_rate().get(), 1200);
    }

    #[test]
    fn mac_from_config_falls_back_to_node_id() {
        let config = test_port_config("uhf", None);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mac =
            Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
        assert_eq!(mac.local_id(), test_id("VK3XX"));
    }

    // -- port::Mac --

    fn test_mac() -> (Mac, crossbeam_channel::Receiver<Bytes>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mac = Mac::for_tests("vhf", test_id("VK3XX-1"), tx)
            .with_hamaddrs(vec![ham("VK3XX")])
            .with_digipeat(vec![test_id("RELAY")], None)
            .with_params(NegotiatedParams::from(protocol::ax25::state::Configured {
                window_size: WindowSize::new(7, Modulus::Mod8).unwrap(),
                ..Default::default()
            }));
        (mac, rx)
    }

    #[test]
    fn a_port_on_a_wire_reckons_t1_from_its_rate_and_asks_for_no_modulation() {
        let config = PortConfig {
            medium: Medium::Wire {
                rate: NonZeroU32::new(64000).unwrap(),
            },
            ..test_port_config("axip", None)
        };
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mac =
            Mac::from_config(&config, test_id("VK3XX"), ham("VK3XX"), BTreeMap::new(), tx).unwrap();
        assert_eq!(mac.baud_rate().get(), 64000);
        assert_eq!(
            transmission(&config.medium),
            None,
            "a wire asks for no modulation"
        );
    }

    #[test]
    fn mac_accessors() {
        let (mac, _rx) = test_mac();
        assert_eq!(mac.name(), "vhf");
        assert_eq!(mac.local_id(), test_id("VK3XX-1"));
        assert_eq!(
            mac.hamaddrs(),
            &[HamAddr::try_from_callsign("VK3XX").unwrap()]
        );
        assert_eq!(mac.digipeat_ids(), &[test_id("RELAY")]);
        assert_eq!(mac.baud_rate().get(), 1200);
        assert_eq!(mac.kill_timeout(), Some(Duration::from_secs(600)));
        assert!(mac.peer_versions().is_empty());
    }

    #[test]
    fn mac_transmit_sends_on_channel() {
        let (mac, rx) = test_mac();
        mac.transmit(Bytes::from_static(b"test-frame"));
        let received = rx.try_recv().expect("expected bytes on channel");
        assert_eq!(&received[..], b"test-frame");
    }

    #[test]
    fn mac_transmit_full_channel_does_not_panic() {
        let (tx, _rx) = crossbeam_channel::bounded(0); // zero-capacity
        let mac = Mac::for_tests("full", test_id("VK3XX"), tx)
            .with_params(NegotiatedParams::from(protocol::ax25::state::Configured {
                window_size: WindowSize::new(7, Modulus::Mod8).unwrap(),
                ..Default::default()
            }))
            .with_kill_timeout(None);
        // Should log a warning, not panic.
        mac.transmit(Bytes::from_static(b"dropped"));
    }

    /// Holds channel endpoints that must stay alive for the port to work.
    /// Dropping this struct cleanly disconnects both channels.
    struct TestChannels {
        _in_tx: crossbeam_channel::Sender<crate::modem::Frame>,
        _out_rx: tokio::sync::mpsc::Receiver<TransmitRequest>,
        _switch: switch::Handle,
        _mgmt_rx: crossbeam_channel::Receiver<switch::Command>,
    }

    fn test_port_channels() -> (Port, TestChannels) {
        let (in_tx, in_rx) = crossbeam_channel::bounded(HEARD_STATIONS.get() + 16);
        let (out_tx, out_rx) = tokio::sync::mpsc::channel(16);

        // Build a switch::Handle with a port transmit channel.
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();

        let config = PortConfig {
            digipeat_to: None,
            name: "test".into(),
            number: num(1),
            modem: "tw".into(),
            channel: "test-ch".into(),
            callsign: Some(test_id("VK3XX-1")),
            hamaddr: None,
            medium: Medium::Radio {
                modulation: Modulation::Afsk1200,
                framing: Framing::Hdlc,
            },
            ax25: Ax25Params::default(),
            digipeat_aliases: vec![test_id("RELAY")],
            netrom: crate::config::PortNetrom::default(),
            arngll: crate::config::PortArngll::default(),
        };

        let mac = Arc::new(
            Mac::from_config(
                &config,
                test_id("VK3XX"),
                ham("VK3XX"),
                BTreeMap::new(),
                port_tx,
            )
            .unwrap(),
        );

        let mut ports = BTreeMap::new();
        ports.insert(num(1), Arc::clone(&mac));
        let switch = switch::Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);

        let switch_port = SwitchPort {
            switch: switch.clone(),
            port_rx,
        };
        let port = Port::new(
            num(1),
            mac,
            &config,
            PortHandle {
                rx: in_rx,
                tx: out_tx,
                dcd_rx: crossbeam_channel::bounded(1).1,
            },
            Arc::new(AtomicBool::new(false)),
            switch_port,
        );
        (
            port,
            TestChannels {
                _in_tx: in_tx,
                _out_rx: out_rx,
                _switch: switch,
                _mgmt_rx: mgmt_rx,
            },
        )
    }

    // -- how a frame goes out --

    fn sabm(dst: &str, src: &str) -> Bytes {
        protocol::ax25::Frame::command_u(
            test_id(dst),
            test_id(src),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        )
        .encode()
    }

    fn heard(
        in_tx: &crossbeam_channel::Sender<crate::modem::Frame>,
        from: &str,
        modulation: i32,
        framing: i32,
    ) {
        in_tx
            .send(crate::modem::Frame {
                channel: "test-ch".into(),
                modulation,
                framing,
                payload: sabm("VK3XX-1", from),
                ..Default::default()
            })
            .unwrap();
    }

    /// What the port answered the frames it heard with, which is not
    /// what these tests are about.
    fn drain(out_rx: &mut tokio::sync::mpsc::Receiver<TransmitRequest>) {
        while out_rx.try_recv().is_ok() {}
    }

    fn sent(out_rx: &mut tokio::sync::mpsc::Receiver<TransmitRequest>) -> (i32, i32) {
        let req = out_rx.try_recv().expect("a frame was given to the modem");
        (req.modulation as i32, req.framing as i32)
    }

    #[test]
    fn a_reply_goes_out_the_way_the_frame_it_answers_came_in() {
        let (mut port, mut ch) = test_port_channels();
        heard(&ch._in_tx, "N7LEM", 1, 3);
        heard(&ch._in_tx, "VK2DOT", 2, 2);
        heard(&ch._in_tx, "VK2DOT", 2, 1);
        drop(std::mem::replace(
            &mut ch._in_tx,
            crossbeam_channel::bounded(1).0,
        ));
        port.run();
        drain(&mut ch._out_rx);

        port.transmit_to_modem(sabm("N7LEM", "VK3XX-1"));
        assert_eq!(
            sent(&mut ch._out_rx),
            (1, 3),
            "N7LEM was last heard in IL2P"
        );
        port.transmit_to_modem(sabm("VK2DOT", "VK3XX-1"));
        assert_eq!(
            sent(&mut ch._out_rx),
            (2, 1),
            "VK2DOT was last heard in HDLC at 9600"
        );
        port.transmit_to_modem(sabm("W1AW", "VK3XX-1"));
        assert_eq!(
            sent(&mut ch._out_rx),
            (1, 1),
            "a station never heard gets the port's own"
        );
    }

    #[test]
    fn a_modem_that_does_not_say_how_it_heard_leaves_the_port_its_choice() {
        let (mut port, mut ch) = test_port_channels();
        heard(&ch._in_tx, "N7LEM", 0, 0);
        heard(&ch._in_tx, "VK2DOT", 0, 3);
        drop(std::mem::replace(
            &mut ch._in_tx,
            crossbeam_channel::bounded(1).0,
        ));
        port.run();
        drain(&mut ch._out_rx);

        port.transmit_to_modem(sabm("N7LEM", "VK3XX-1"));
        assert_eq!(sent(&mut ch._out_rx), (1, 1));
        port.transmit_to_modem(sabm("VK2DOT", "VK3XX-1"));
        assert_eq!(
            sent(&mut ch._out_rx),
            (1, 3),
            "the framing was said, the modulation was not"
        );
    }

    #[test]
    fn the_stations_a_port_remembers_hearing_are_bounded() {
        let (mut port, mut ch) = test_port_channels();
        heard(&ch._in_tx, "N7LEM", 1, 3);
        for n in 0..HEARD_STATIONS.get() {
            heard(&ch._in_tx, &format!("K{n:05}"), 1, 2);
        }
        drop(std::mem::replace(
            &mut ch._in_tx,
            crossbeam_channel::bounded(1).0,
        ));
        port.run();
        drain(&mut ch._out_rx);

        port.transmit_to_modem(sabm("N7LEM", "VK3XX-1"));
        assert_eq!(sent(&mut ch._out_rx), (1, 1), "the oldest was forgotten");
        port.transmit_to_modem(sabm("K00000", "VK3XX-1"));
        assert_eq!(sent(&mut ch._out_rx), (1, 2));
    }

    // -- modulation/framing mapping --

    #[test]
    fn a_configured_modulation_is_the_proto_value_of_the_same_name() {
        use crate::modem::Modulation as Wire;
        assert_eq!(Wire::from(Modulation::Afsk1200) as i32, 1);
        assert_eq!(Wire::from(Modulation::G3ruh9600) as i32, 2);
        assert_eq!(Wire::from(Modulation::Qpsk) as i32, 3);
        assert_eq!(Wire::from(Modulation::Oqpsk) as i32, 4);
    }

    #[test]
    fn a_configured_framing_is_the_proto_value_of_the_same_name() {
        use crate::modem::Framing as Wire;
        assert_eq!(Wire::from(Framing::Hdlc) as i32, 1);
        assert_eq!(Wire::from(Framing::Fx25) as i32, 2);
        assert_eq!(Wire::from(Framing::Il2p) as i32, 3);
        assert_eq!(Wire::from(Framing::Ieee802154) as i32, 4);
    }

    // -- Port::new --

    #[test]
    fn a_mac_says_the_modem_and_channel_it_is_on() {
        let (port, _ch) = test_port_channels();
        assert_eq!(
            port.mac.description(num(1)),
            Description {
                id: num(1),
                name: "test".into(),
                station: test_id("VK3XX-1"),
                modem: "tw".into(),
                channel: "test-ch".into(),
            }
        );
    }

    #[test]
    fn port_new_uses_port_callsign() {
        let (port, _ch) = test_port_channels();
        assert_eq!(port.mac.local_id(), test_id("VK3XX-1"));
    }

    #[test]
    fn port_new_falls_back_to_node_id() {
        let (_in_tx, in_rx) = crossbeam_channel::bounded(16);
        let (out_tx, _out_rx) = tokio::sync::mpsc::channel(16);
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let switch = switch::Handle::new(Arc::new(BTreeMap::new()), test_id("NJ7P"), mgmt_tx);

        let config = PortConfig {
            digipeat_to: None,
            name: "fallback".into(),
            number: num(1),
            modem: "tw".into(),
            channel: "ch".into(),
            callsign: None,
            hamaddr: None,
            medium: Medium::Radio {
                modulation: Modulation::Afsk1200,
                framing: Framing::Hdlc,
            },
            ax25: Ax25Params::default(),
            digipeat_aliases: vec![],
            netrom: crate::config::PortNetrom::default(),
            arngll: crate::config::PortArngll::default(),
        };

        let mac = Arc::new(
            Mac::from_config(
                &config,
                test_id("VK3XX"),
                ham("VK3XX"),
                BTreeMap::new(),
                port_tx,
            )
            .unwrap(),
        );

        let switch_port = SwitchPort { switch, port_rx };
        let port = Port::new(
            num(1),
            mac,
            &config,
            PortHandle {
                rx: in_rx,
                tx: out_tx,
                dcd_rx: crossbeam_channel::bounded(1).1,
            },
            Arc::new(AtomicBool::new(false)),
            switch_port,
        );
        assert_eq!(port.mac.local_id(), test_id("VK3XX"));
    }

    // -- run loop integration --

    #[test]
    fn run_loop_processes_frame_from_channel() {
        let (in_tx, in_rx) = crossbeam_channel::bounded(16);
        let (out_tx, _out_rx) = tokio::sync::mpsc::channel(16);
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();

        let config = PortConfig {
            digipeat_to: None,
            name: "run-test".into(),
            number: num(1),
            modem: "tw".into(),
            channel: "ch".into(),
            callsign: Some(test_id("VK3XX-1")),
            hamaddr: None,
            medium: Medium::Radio {
                modulation: Modulation::Afsk1200,
                framing: Framing::Hdlc,
            },
            ax25: Ax25Params::default(),
            digipeat_aliases: vec![],
            netrom: crate::config::PortNetrom::default(),
            arngll: crate::config::PortArngll::default(),
        };

        let mac = Arc::new(
            Mac::from_config(
                &config,
                test_id("VK3XX"),
                ham("VK3XX"),
                BTreeMap::new(),
                port_tx,
            )
            .unwrap(),
        );

        // Register the Mac in the switch so route_frame can find it.
        let mut ports = BTreeMap::new();
        ports.insert(num(1), Arc::clone(&mac));
        let switch = switch::Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);
        // The node answers only calls a listener registered for.
        let (_listener, _calls) = switch.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("VK3XX-1")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        let switch_port = SwitchPort {
            switch: switch.clone(),
            port_rx,
        };
        let mut port = Port::new(
            num(1),
            mac,
            &config,
            PortHandle {
                rx: in_rx,
                tx: out_tx,
                dcd_rx: crossbeam_channel::bounded(1).1,
            },
            Arc::new(AtomicBool::new(false)),
            switch_port,
        );

        // Send a SABM frame via the inbound channel, then drop to trigger shutdown.
        let sabm = protocol::ax25::Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        let raw = sabm.encode();

        in_tx
            .send(crate::modem::Frame {
                channel: "ch".into(),
                payload: raw,
                ..Default::default()
            })
            .unwrap();

        // Drop sender to cause the run loop to exit after processing.
        drop(in_tx);

        // Run the loop -- it processes the frame then exits on disconnect.
        port.run();

        // A link entry should have been created in the switch.
        let key: switch::LinkKey = (test_id("N7LEM"), test_id("VK3XX-1"));
        assert!(
            switch.lookup_link(&key).is_some(),
            "link entry should be created via run loop"
        );

        // A NewLink command should have been sent to management.
        let cmd = mgmt_rx.try_recv().expect("expected NewLink command");
        assert!(
            matches!(cmd, switch::Command::NewLink { .. }),
            "expected NewLink command"
        );
    }
}
