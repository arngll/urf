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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bytes::Bytes;
use tracing::{debug, info, warn};

use protocol::ax25::Frame;
use protocol::ax25::state::NegotiatedParams;
use protocol::hamaddr::HamAddr;
use protocol::station;
use protocol::{LinkFrame, classify};

use crate::config::{Framing, Modulation, PortConfig};
use crate::modem_adapter::{PortHandle, TransmitRequest};
use crate::switch::{self, LinkEntry, LinkKey, LinkParams};

/// Opaque port identifier for internal routing.
///
/// Ports have human-readable names (from config) but internal routing
/// uses `Id` for lightweight hot-path lookup.  Assigned sequentially
/// at startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[allow(dead_code)] // Wired into switch in ukza-y3s.5.
pub(crate) struct Id(pub(crate) u16);

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The port's typed face to upper layers.
///
/// Holds immutable port identity, configuration, and a hidden transmit
/// channel.  The switch holds `Arc<Mac>` per port — upper layers call
/// methods on Mac rather than sending on channels directly.
#[allow(dead_code)] // Wired into switch in ukza-y3s.5.
pub(crate) struct Mac {
    /// Human-readable port name (from config, for logging).
    name: String,
    /// Our AX.25 station ID on this port.
    local_id: station::Id,
    /// Our ARNGLL addresses.
    hamaddrs: Vec<HamAddr>,
    /// Digipeat aliases for this port.
    digipeat_ids: Vec<station::Id>,
    /// Default negotiated params for new links.
    default_params: NegotiatedParams,
    /// Physical link baud rate.
    baud_rate: u32,
    /// Kill timer duration for new links.
    kill_timeout: Duration,
    /// Per-peer version overrides.
    peer_overrides: BTreeMap<station::Id, protocol::ax25::VersionOverride>,
    /// Transmit channel (hidden — use [`Mac::transmit`]).
    tx: crossbeam_channel::Sender<Bytes>,
}

#[allow(dead_code)] // Wired into switch/link in ukza-y3s.5 and ukza-y3s.6.
impl Mac {
    /// Construct a Mac from port configuration.
    ///
    /// Derives identity and link parameters from `config`.  The port
    /// callsign overrides `node_id` when present.
    pub(crate) fn from_config(
        config: &PortConfig,
        node_id: station::Id,
        hamaddrs: Vec<HamAddr>,
        peer_overrides: BTreeMap<station::Id, protocol::ax25::VersionOverride>,
        tx: crossbeam_channel::Sender<Bytes>,
    ) -> Self {
        Self {
            name: config.name.clone(),
            local_id: config.callsign.unwrap_or(node_id),
            hamaddrs,
            digipeat_ids: config.digipeat_aliases.clone(),
            default_params: NegotiatedParams::from_config(
                config.ax25.window_size,
                config.ax25.max_frame_size,
                config.ax25.t1,
                config.ax25.t2,
                config.ax25.t3,
                config.ax25.n2,
            ),
            baud_rate: config.default_modulation.baud_rate(),
            kill_timeout: Duration::from_secs(config.ax25.kill_timeout_secs.into()),
            peer_overrides,
            tx,
        }
    }

    /// Construct a Mac with explicit fields (for tests).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        name: String,
        local_id: station::Id,
        hamaddrs: Vec<HamAddr>,
        digipeat_ids: Vec<station::Id>,
        default_params: NegotiatedParams,
        baud_rate: u32,
        kill_timeout: Duration,
        peer_overrides: BTreeMap<station::Id, protocol::ax25::VersionOverride>,
        tx: crossbeam_channel::Sender<Bytes>,
    ) -> Self {
        Self {
            name,
            local_id,
            hamaddrs,
            digipeat_ids,
            default_params,
            baud_rate,
            kill_timeout,
            peer_overrides,
            tx,
        }
    }

    /// Transmit raw bytes on this port.
    pub(crate) fn transmit(&self, bytes: Bytes) {
        if let Err(e) = self.tx.try_send(bytes) {
            tracing::warn!(port = %self.name, "port transmit channel full: {e}");
        }
    }

    /// Human-readable port name.
    pub(crate) fn name(&self) -> &str {
        &self.name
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

    /// Default negotiated params for new links.
    pub(crate) fn default_params(&self) -> &NegotiatedParams {
        &self.default_params
    }

    /// Physical link baud rate.
    pub(crate) fn baud_rate(&self) -> u32 {
        self.baud_rate
    }

    /// Kill timer duration.
    pub(crate) fn kill_timeout(&self) -> Duration {
        self.kill_timeout
    }

    /// Per-peer version overrides.
    pub(crate) fn peer_overrides(&self) -> &BTreeMap<station::Id, protocol::ax25::VersionOverride> {
        &self.peer_overrides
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
    /// Default modulation for transmit (proto i32 value).
    modulation: i32,
    /// Default framing for transmit (proto i32 value).
    framing: i32,
    /// Shared routing table for frame dispatch.
    switch: switch::Handle,
    /// Frames from link threads to transmit on the modem.
    port_rx: crossbeam_channel::Receiver<Bytes>,
    /// Shutdown flag (set by signal handler).
    shutdown: Arc<AtomicBool>,
}

/// How often to check the shutdown flag when the select loop is idle.
const SHUTDOWN_CHECK_INTERVAL: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

/// Map a `Modulation` enum to the proto i32 value.
fn modulation_to_proto(m: Modulation) -> i32 {
    match m {
        Modulation::Afsk1200 => 1,
        Modulation::G3ruh9600 => 2,
        Modulation::Qpsk => 3,
        Modulation::Oqpsk => 4,
    }
}

/// Map a `Framing` enum to the proto i32 value.
fn framing_to_proto(f: Framing) -> i32 {
    match f {
        Framing::Hdlc => 1,
        Framing::Fx25 => 2,
        Framing::Il2p => 3,
        Framing::Ieee802154 => 4,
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
            modulation: modulation_to_proto(config.default_modulation),
            framing: framing_to_proto(config.default_framing),
            switch: switch_port.switch,
            port_rx: switch_port.port_rx,
            shutdown,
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
            crossbeam_channel::select! {
                recv(self.handle.rx) -> result => {
                    match result {
                        Ok(frame) => self.handle_received_frame(&frame.payload),
                        Err(_) => {
                            info!(port = %self.mac.name(), "modem channel disconnected");
                            break;
                        }
                    }
                }
                recv(self.port_rx) -> result => {
                    match result {
                        Ok(bytes) => self.transmit_to_modem(bytes),
                        Err(_) => break, // switch shut down
                    }
                }
                default(SHUTDOWN_CHECK_INTERVAL) => {}
            }
            if self.shutdown.load(Ordering::Relaxed) {
                // Graceful shutdown is now handled by link threads.
                break;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Frame handling
// ---------------------------------------------------------------------------

impl Port {
    fn handle_received_frame(&mut self, raw: &[u8]) {
        crate::metrics::record_frame_received(self.mac.name());
        match classify(raw) {
            Ok(LinkFrame::Ax25(frame)) => self.dispatch_ax25(frame),
            Ok(LinkFrame::Arngll(info, payload)) => {
                self.dispatch_arngll(&info, &payload, raw);
            }
            Err(e) => {
                debug!(port = %self.mac.name(), error = %e, "unrecognized frame");
            }
        }
    }

    fn dispatch_ax25(&self, frame: Frame) {
        // Digipeat and bridge routing are the switch's job (Task 8).
        // The port just dispatches frames addressed to us.
        if self.frame_is_for_us(&frame) {
            let key = (*frame.src_id(), self.mac.local_id());
            self.dispatch_to_link(key, frame);
        }
    }

    /// An AX.25 frame is "for us" if the destination matches our local ID.
    fn frame_is_for_us(&self, frame: &Frame) -> bool {
        *frame.dst_id() == self.mac.local_id()
    }

    fn dispatch_arngll(&mut self, info: &protocol::arngll::FrameInfo, payload: &[u8], raw: &[u8]) {
        // 1. Relay check.
        if let Some(relayed) = protocol::arngll::relay::relay(info, self.mac.hamaddrs()) {
            self.transmit_to_modem(relayed.to_vec(payload).into());
        }

        // 2. MAC ack.
        if let Some(ack) = protocol::arngll::relay::generate_ack(info, raw) {
            self.transmit_to_modem(ack.to_vec(&[]).into());
        }
    }

    /// Route a frame to the link thread for the given key, creating one
    /// if none exists.
    fn dispatch_to_link(&self, key: LinkKey, frame: Frame) {
        // Fast path: existing link — read lock only, no allocation.
        if let Some(tx) = self.switch.lookup_link(&key) {
            if let Err(e) = tx.try_send(frame) {
                warn!(port = %self.mac.name(), error = %e, "link channel full or disconnected");
            }
            return;
        }

        // Slow path: new link — allocate channel, atomic insert.
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        let entry = LinkEntry {
            tx: link_tx.clone(),
            port: self.port_id,
        };

        if let Some(existing_tx) = self.switch.get_or_insert_link(key, entry) {
            // Lost the insert race — another port created it first.
            if let Err(e) = existing_tx.try_send(frame) {
                warn!(port = %self.mac.name(), error = %e, "link channel full or disconnected");
            }
            return;
        }

        // We inserted a new placeholder — queue the initial frame
        // and request link thread creation.
        let _ = link_tx.try_send(frame);

        let version_override = self
            .mac
            .peer_overrides()
            .get(&key.0)
            .copied()
            .unwrap_or(protocol::ax25::VersionOverride::Auto);

        let link_params = LinkParams {
            params: self.mac.default_params().clone(),
            baud_rate: self.mac.baud_rate(),
            kill_timeout: self.mac.kill_timeout(),
            version_override,
        };
        self.switch
            .request_new_link(key, self.port_id, link_rx, link_params);
    }

    /// Wrap raw bytes in a TransmitRequest and send to the modem.
    fn transmit_to_modem(&self, bytes: Bytes) {
        crate::metrics::record_frame_transmitted(self.mac.name());
        let req = TransmitRequest {
            modulation: self.modulation,
            framing: self.framing,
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
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use crate::config::Ax25Params;

    use protocol::ax25::frame::UnnumberedKind;
    use protocol::station;

    // -- port::Id --

    #[test]
    fn port_id_display() {
        let id = super::Id(42);
        assert_eq!(format!("{id}"), "42");
    }

    #[test]
    fn port_id_copy_eq_ord() {
        let a = super::Id(1);
        let b = super::Id(2);
        let a2 = a; // Copy
        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert!(a < b);
    }

    #[test]
    fn port_id_btree_key() {
        let mut map = BTreeMap::new();
        map.insert(super::Id(0), "vhf");
        map.insert(super::Id(1), "uhf");
        assert_eq!(map[&super::Id(0)], "vhf");
        assert_eq!(map[&super::Id(1)], "uhf");
    }

    fn test_id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    // -- Mac::from_config --

    fn test_port_config(name: &str, callsign: Option<&str>) -> PortConfig {
        PortConfig {
            name: name.into(),
            channel: "ch".into(),
            callsign: callsign.map(test_id),
            modulations: vec![Modulation::Afsk1200],
            framings: vec![Framing::Hdlc],
            default_modulation: Modulation::Afsk1200,
            default_framing: Framing::Hdlc,
            ax25: Ax25Params::default(),
            digipeat_aliases: vec![test_id("RELAY")],
        }
    }

    #[test]
    fn mac_from_config_derives_fields() {
        let config = test_port_config("vhf", Some("VK3XX-1"));
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mac = Mac::from_config(
            &config,
            test_id("VK3XX"),
            vec![HamAddr::try_from_callsign("VK3XX").unwrap()],
            BTreeMap::new(),
            tx,
        );
        assert_eq!(mac.name(), "vhf");
        // Port callsign overrides node_id.
        assert_eq!(mac.local_id(), test_id("VK3XX-1"));
        assert_eq!(mac.digipeat_ids(), &[test_id("RELAY")]);
        assert_eq!(mac.baud_rate(), 1200);
    }

    #[test]
    fn mac_from_config_falls_back_to_node_id() {
        let config = test_port_config("uhf", None);
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mac = Mac::from_config(&config, test_id("VK3XX"), vec![], BTreeMap::new(), tx);
        assert_eq!(mac.local_id(), test_id("VK3XX"));
    }

    // -- port::Mac --

    fn test_mac() -> (Mac, crossbeam_channel::Receiver<Bytes>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mac = Mac {
            name: "vhf".into(),
            local_id: test_id("VK3XX-1"),
            hamaddrs: vec![HamAddr::try_from_callsign("VK3XX").unwrap()],
            digipeat_ids: vec![test_id("RELAY")],
            default_params: NegotiatedParams::from_config(
                7,
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
            ),
            baud_rate: 1200,
            kill_timeout: Duration::from_secs(600),
            peer_overrides: BTreeMap::new(),
            tx,
        };
        (mac, rx)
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
        assert_eq!(mac.baud_rate(), 1200);
        assert_eq!(mac.kill_timeout(), Duration::from_secs(600));
        assert!(mac.peer_overrides().is_empty());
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
        let mac = Mac {
            name: "full".into(),
            local_id: test_id("VK3XX"),
            hamaddrs: vec![],
            digipeat_ids: vec![],
            default_params: NegotiatedParams::from_config(
                7,
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
            ),
            baud_rate: 1200,
            kill_timeout: Duration::ZERO,
            peer_overrides: BTreeMap::new(),
            tx,
        };
        // Should log a warning, not panic.
        mac.transmit(Bytes::from_static(b"dropped"));
    }

    /// Holds channel endpoints that must stay alive for the port to work.
    /// Dropping this struct cleanly disconnects both channels.
    struct TestChannels {
        _in_tx: crossbeam_channel::Sender<crate::modem::Frame>,
        out_rx: tokio::sync::mpsc::Receiver<TransmitRequest>,
        switch: switch::Handle,
        _mgmt_rx: crossbeam_channel::Receiver<switch::Command>,
    }

    fn test_port_channels() -> (Port, TestChannels) {
        let (in_tx, in_rx) = crossbeam_channel::bounded(16);
        let (out_tx, out_rx) = tokio::sync::mpsc::channel(16);

        // Build a switch::Handle with a port transmit channel.
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();

        let config = PortConfig {
            name: "test".into(),
            channel: "test-ch".into(),
            callsign: Some(test_id("VK3XX-1")),
            modulations: vec![Modulation::Afsk1200],
            framings: vec![Framing::Hdlc],
            default_modulation: Modulation::Afsk1200,
            default_framing: Framing::Hdlc,
            ax25: Ax25Params::default(),
            digipeat_aliases: vec![test_id("RELAY")],
        };

        let mac = Arc::new(Mac::from_config(
            &config,
            test_id("VK3XX"),
            vec![HamAddr::try_from_callsign("VK3XX").unwrap()],
            BTreeMap::new(),
            port_tx,
        ));

        let mut ports = BTreeMap::new();
        ports.insert(Id(0), Arc::clone(&mac));
        let switch = switch::Handle::new(Arc::new(ports), mgmt_tx);

        let switch_port = SwitchPort {
            switch: switch.clone(),
            port_rx,
        };
        let port = Port::new(
            Id(0),
            mac,
            &config,
            PortHandle {
                rx: in_rx,
                tx: out_tx,
            },
            Arc::new(AtomicBool::new(false)),
            switch_port,
        );
        (
            port,
            TestChannels {
                _in_tx: in_tx,
                out_rx,
                switch,
                _mgmt_rx: mgmt_rx,
            },
        )
    }

    // -- frame_is_for_us --

    #[test]
    fn frame_for_us_matching_dst() {
        let (port, _ch) = test_port_channels();
        let frame = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        assert!(port.frame_is_for_us(&frame));
    }

    #[test]
    fn frame_not_for_us_different_dst() {
        let (port, _ch) = test_port_channels();
        let frame = Frame::command_u(
            test_id("OTHER"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        assert!(!port.frame_is_for_us(&frame));
    }

    #[test]
    fn frame_not_for_us_alias_only() {
        // Digipeat alias should NOT count as "for us" in direct addressing.
        let (port, _ch) = test_port_channels();
        let frame = Frame::command_u(
            test_id("RELAY"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        assert!(!port.frame_is_for_us(&frame));
    }

    // -- modulation/framing mapping --

    #[test]
    fn modulation_proto_mapping() {
        assert_eq!(modulation_to_proto(Modulation::Afsk1200), 1);
        assert_eq!(modulation_to_proto(Modulation::G3ruh9600), 2);
        assert_eq!(modulation_to_proto(Modulation::Qpsk), 3);
        assert_eq!(modulation_to_proto(Modulation::Oqpsk), 4);
    }

    #[test]
    fn framing_proto_mapping() {
        assert_eq!(framing_to_proto(Framing::Hdlc), 1);
        assert_eq!(framing_to_proto(Framing::Fx25), 2);
        assert_eq!(framing_to_proto(Framing::Il2p), 3);
        assert_eq!(framing_to_proto(Framing::Ieee802154), 4);
    }

    // -- Port::new --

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
        let switch = switch::Handle::new(Arc::new(BTreeMap::new()), mgmt_tx);

        let config = PortConfig {
            name: "fallback".into(),
            channel: "ch".into(),
            callsign: None,
            modulations: vec![Modulation::Afsk1200],
            framings: vec![Framing::Hdlc],
            default_modulation: Modulation::Afsk1200,
            default_framing: Framing::Hdlc,
            ax25: Ax25Params::default(),
            digipeat_aliases: vec![],
        };

        let mac = Arc::new(Mac::from_config(
            &config,
            test_id("VK3XX"),
            vec![],
            BTreeMap::new(),
            port_tx,
        ));

        let switch_port = SwitchPort { switch, port_rx };
        let port = Port::new(
            Id(0),
            mac,
            &config,
            PortHandle {
                rx: in_rx,
                tx: out_tx,
            },
            Arc::new(AtomicBool::new(false)),
            switch_port,
        );
        assert_eq!(port.mac.local_id(), test_id("VK3XX"));
    }

    // -- frame dispatch --

    #[test]
    fn frame_not_for_us_produces_nothing() {
        let (port, mut ch) = test_port_channels();

        // Frame addressed to someone else.
        let frame = Frame::command_u(
            test_id("OTHER"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_ax25(frame);

        assert!(
            ch.out_rx.try_recv().is_err(),
            "no transmission for frame not addressed to us"
        );
        assert!(
            ch.switch.has_no_links(),
            "no link created for frame not for us"
        );
    }

    #[test]
    fn raw_ax25_sabm_classifies_and_dispatches() {
        let (mut port, ch) = test_port_channels();

        // Encode a SABM frame to raw bytes.
        let sabm = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        let raw = sabm.encode();

        // Feed raw bytes -- should classify as AX.25 and dispatch via switch.
        port.handle_received_frame(&raw);

        // A link entry should now exist in the switch.
        let key: LinkKey = (test_id("N7LEM"), test_id("VK3XX-1"));
        assert!(
            ch.switch.lookup_link(&key).is_some(),
            "link entry should be created in switch"
        );
    }

    #[test]
    fn raw_unrecognized_bytes_ignored() {
        let (mut port, mut ch) = test_port_channels();

        // Garbage bytes -- should not panic or produce output.
        port.handle_received_frame(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);

        assert!(ch.out_rx.try_recv().is_err());
    }

    // -- ARNGLL dispatch --

    #[test]
    fn arngll_relay_produces_relayed_frame() {
        let (mut port, mut ch) = test_port_channels();

        // Build an ARNGLL data frame with relay = our hamaddr, direction Inbound.
        let raw = build_arngll_relay_frame("VK3XX");

        port.handle_received_frame(&raw);

        // Should produce a relayed frame (direction flipped to Outbound).
        let req = ch.out_rx.try_recv().expect("expected relayed frame");
        assert!(!req.payload.is_empty());
    }

    #[test]
    fn arngll_no_relay_when_not_our_address() {
        let (mut port, mut ch) = test_port_channels();

        let raw = build_arngll_relay_frame("OTHER");

        port.handle_received_frame(&raw);

        assert!(
            ch.out_rx.try_recv().is_err(),
            "no relay when address doesn't match"
        );
    }

    // -- run loop integration --

    #[test]
    fn run_loop_processes_frame_from_channel() {
        let (in_tx, in_rx) = crossbeam_channel::bounded(16);
        let (out_tx, _out_rx) = tokio::sync::mpsc::channel(16);
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let switch = switch::Handle::new(Arc::new(BTreeMap::new()), mgmt_tx);

        let config = PortConfig {
            name: "run-test".into(),
            channel: "ch".into(),
            callsign: Some(test_id("VK3XX-1")),
            modulations: vec![Modulation::Afsk1200],
            framings: vec![Framing::Hdlc],
            default_modulation: Modulation::Afsk1200,
            default_framing: Framing::Hdlc,
            ax25: Ax25Params::default(),
            digipeat_aliases: vec![],
        };

        let mac = Arc::new(Mac::from_config(
            &config,
            test_id("VK3XX"),
            vec![],
            BTreeMap::new(),
            port_tx,
        ));

        let switch_port = SwitchPort {
            switch: switch.clone(),
            port_rx,
        };
        let mut port = Port::new(
            Id(0),
            mac,
            &config,
            PortHandle {
                rx: in_rx,
                tx: out_tx,
            },
            Arc::new(AtomicBool::new(false)),
            switch_port,
        );

        // Send a SABM frame via the inbound channel, then drop to trigger shutdown.
        let sabm = Frame::command_u(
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
        let key: LinkKey = (test_id("N7LEM"), test_id("VK3XX-1"));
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

    fn build_arngll_relay_frame(relay_call: &str) -> Vec<u8> {
        use protocol::arngll::{Direction, FrameInfo};
        FrameInfo::data(
            HamAddr::try_from_callsign("X1X").unwrap(),
            HamAddr::try_from_callsign("N7LEM").unwrap(),
            Some((
                HamAddr::try_from_callsign(relay_call).unwrap(),
                Direction::Inbound,
            )),
        )
        .to_vec(b"test")
    }
}
