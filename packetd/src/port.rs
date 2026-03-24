//! Per-port thread event loop.
//!
//! Each radio port runs in its own OS thread with a synchronous
//! crossbeam `select!` loop.  The port owns AX.25 link state machines,
//! a timer store, and modem adapter channels.
//!
//! Design: [architecture](../../docs/design/ax25-netrom-architecture.md)

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tracing::{debug, info, trace, warn};

use protocol::ax25::Frame;
use protocol::ax25::digipeat::digipeat;
use protocol::ax25::link::{Event, Link};
use protocol::ax25::state::{
    Disconnected, Effects, Indication, LinkContext, NegotiatedParams, TimerControl, TimerId,
    Timers, Transmit,
};
use protocol::hamaddr::HamAddr;
use protocol::station;
use protocol::{LinkFrame, classify};

use crate::config::{Ax25Params, Framing, Modulation, PortConfig};
use crate::modem_adapter::{PortHandle, TransmitRequest};

/// Key for AX.25 link state machines: (remote, local) station IDs.
type LinkKey = (station::Id, station::Id);

/// Per-port thread state.
pub(crate) struct Port {
    /// Port name (from config).
    name: String,
    /// Our AX.25 station ID on this port.
    local_id: station::Id,
    /// Our ARNGLL addresses.
    hamaddrs: Vec<HamAddr>,
    /// AX.25 digipeat aliases (plus our own local_id).
    digipeat_ids: Vec<station::Id>,
    /// Modem communication channels.
    handle: PortHandle,
    /// Default modulation for transmit (proto i32 value).
    modulation: i32,
    /// Default framing for transmit (proto i32 value).
    framing: i32,
    /// AX.25 link state machines, keyed by (remote, local).
    links: BTreeMap<LinkKey, Link>,
    /// AX.25 link contexts (params per link).
    contexts: BTreeMap<LinkKey, LinkContext>,
    /// Default negotiated params (from config).
    default_params: NegotiatedParams,
    /// Timer store: (deadline, seq) -> (link key, timer ID).
    /// The sequence number breaks ties when two timers have the same deadline.
    timers: BTreeMap<(Instant, u64), (LinkKey, TimerId)>,
    /// Monotonic counter for timer insertion order.
    timer_seq: u64,
    /// Physical link baud rate for adaptive T1 computation.
    baud_rate: u32,
    /// Shutdown flag (set by signal handler).
    shutdown: Arc<AtomicBool>,
    /// Per-peer version overrides (from config).
    peer_overrides: BTreeMap<station::Id, protocol::ax25::VersionOverride>,
    /// Last time user data was received per link (kill timer tracking).
    last_data: BTreeMap<LinkKey, Instant>,
    /// Kill timer duration — disconnect links idle this long with no user data.
    kill_timeout: Duration,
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

/// Build `NegotiatedParams` from config `Ax25Params`.
fn params_from_config(ax25: &Ax25Params) -> NegotiatedParams {
    NegotiatedParams::from_config(
        ax25.window_size,
        ax25.max_frame_size,
        ax25.t1,
        ax25.t2,
        ax25.t3,
        ax25.n2,
    )
}

impl Port {
    /// Create a new port thread state from configuration.
    ///
    /// `node_id` is the node-level station identity.  If the port config
    /// has its own callsign, that overrides `node_id` for this port.
    pub(crate) fn new(
        config: &PortConfig,
        node_id: station::Id,
        hamaddrs: Vec<HamAddr>,
        handle: PortHandle,
        shutdown: Arc<AtomicBool>,
        peer_overrides: BTreeMap<station::Id, protocol::ax25::VersionOverride>,
    ) -> Self {
        let local_id = config.callsign.unwrap_or(node_id);

        // Digipeat IDs: our local_id plus configured aliases.
        let mut digipeat_ids = vec![local_id];
        digipeat_ids.extend_from_slice(&config.digipeat_aliases);

        Self {
            name: config.name.clone(),
            local_id,
            hamaddrs,
            digipeat_ids,
            handle,
            modulation: modulation_to_proto(config.default_modulation),
            framing: framing_to_proto(config.default_framing),
            baud_rate: config.default_modulation.baud_rate(),
            links: BTreeMap::new(),
            contexts: BTreeMap::new(),
            default_params: params_from_config(&config.ax25),
            timers: BTreeMap::new(),
            timer_seq: 0,
            shutdown,
            peer_overrides,
            last_data: BTreeMap::new(),
            kill_timeout: Duration::from_secs(config.ax25.kill_timeout_secs.into()),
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
        info!(port = %self.name, "port thread started");
        loop {
            let timeout = self.nearest_timeout().min(SHUTDOWN_CHECK_INTERVAL);
            crossbeam_channel::select! {
                recv(self.handle.rx) -> result => {
                    match result {
                        Ok(frame) => self.handle_received_frame(&frame.payload),
                        Err(_) => {
                            info!(port = %self.name, "modem channel disconnected, shutting down");
                            break;
                        }
                    }
                }
                default(timeout) => {
                    self.fire_expired_timers();
                    self.reap_idle_links();
                }
            }
            if self.shutdown.load(Ordering::Relaxed) {
                self.graceful_shutdown();
                break;
            }
        }
    }

    /// Send DISC to all active links before exiting.
    fn graceful_shutdown(&mut self) {
        info!(port = %self.name, links = self.links.len(), "graceful shutdown — disconnecting active links");
        let keys: Vec<LinkKey> = self.links.keys().copied().collect();
        for key in keys {
            self.dispatch_link_event(key, Event::DisconnectRequest);
        }
    }
}

// ---------------------------------------------------------------------------
// Frame handling
// ---------------------------------------------------------------------------

impl Port {
    fn handle_received_frame(&mut self, raw: &[u8]) {
        crate::metrics::record_frame_received(&self.name);
        match classify(raw) {
            Ok(LinkFrame::Ax25(frame)) => self.dispatch_ax25(frame),
            Ok(LinkFrame::Arngll(info, payload)) => {
                self.dispatch_arngll(&info, &payload, raw);
            }
            Err(e) => {
                debug!(port = %self.name, error = %e, "unrecognized frame");
            }
        }
    }

    fn dispatch_ax25(&mut self, mut frame: Frame) {
        // 1. Digipeat check — mutates H bit in place.
        if digipeat(&mut frame, &self.digipeat_ids) {
            self.transmit(frame.encode());
        }

        // 2. Is it for us?
        if self.frame_is_for_us(&frame) {
            let key = (*frame.src_id(), self.local_id);
            let event = Event::FrameReceived(frame);
            self.dispatch_link_event(key, event);
        }
    }

    /// An AX.25 frame is "for us" if the destination matches our local ID.
    fn frame_is_for_us(&self, frame: &Frame) -> bool {
        *frame.dst_id() == self.local_id
    }

    fn dispatch_arngll(&mut self, info: &protocol::arngll::FrameInfo, payload: &[u8], raw: &[u8]) {
        // 1. Relay check.
        if let Some(relayed) = protocol::arngll::relay::relay(info, &self.hamaddrs) {
            self.transmit(relayed.to_vec(payload));
        }

        // 2. MAC ack.
        if let Some(ack) = protocol::arngll::relay::generate_ack(info, raw) {
            self.transmit(ack.to_vec(&[]));
        }
    }

    /// Dispatch an event to the link state machine for the given key.
    ///
    /// Creates a new Disconnected link if none exists for this key.
    fn dispatch_link_event(&mut self, key: LinkKey, event: Event) {
        let link = self
            .links
            .remove(&key)
            .unwrap_or(Link::Disconnected(Disconnected));

        let was_disconnected = matches!(link, Link::Disconnected(_));

        trace!(
            port = %self.name, remote = %key.0, local = %key.1,
            state = %link, event = %event, "dispatching link event"
        );

        let ctx = self.contexts.entry(key).or_insert_with(|| {
            let lctx = LinkContext::new(key.1, key.0, self.default_params.clone(), self.baud_rate);
            match self.peer_overrides.get(&key.0) {
                Some(&ovr) => lctx.with_version_override(ovr),
                None => lctx,
            }
        });

        let (new_link, effects) = link.handle(ctx, event);

        if effects == Effects::EMPTY {
            trace!(
                port = %self.name, remote = %key.0, local = %key.1,
                state = %new_link, "event had no effect"
            );
        }

        // Only store non-Disconnected links.  Disconnected is the default
        // state (created on demand above), so storing it wastes memory.
        if !matches!(new_link, Link::Disconnected(_)) {
            // Track new link creation (transition from Disconnected).
            if was_disconnected {
                crate::metrics::record_link_created(&self.name);
            }
            self.links.insert(key, new_link);
        }

        self.process_effects(key, effects);

        // Reap orphaned context when no live link exists for this key.
        if !self.links.contains_key(&key) {
            self.contexts.remove(&key);
        }
    }
}

// ---------------------------------------------------------------------------
// Effects processing
// ---------------------------------------------------------------------------

impl Port {
    fn process_effects(&mut self, key: LinkKey, effects: Effects) {
        match effects.transmit {
            Transmit::Send(frame) => self.transmit(frame.encode()),
            Transmit::Retransmit(frames) => {
                for frame in frames {
                    self.transmit(frame.encode());
                }
            }
            Transmit::None => {}
        }

        match effects.timers {
            Timers::One(tc) => self.apply_timer(key, tc),
            Timers::Two(tc1, tc2) => {
                self.apply_timer(key, tc1);
                self.apply_timer(key, tc2);
            }
            Timers::None => {}
        }

        if let Some(indication) = effects.indication {
            let is_teardown = indication.is_terminal();
            self.handle_indication(&key, indication);

            if is_teardown {
                crate::metrics::record_link_torn_down(&self.name);
                debug!(
                    port = %self.name, remote = %key.0, local = %key.1,
                    "link teardown — removing state and timers"
                );
                // Link was already not re-inserted (Disconnected) by dispatch_link_event.
                // Context cleanup is handled by the post-call guard there.
                // Timers and kill-timer tracking need explicit cleanup here.
                self.timers.retain(|_, (k, _)| *k != key);
                self.last_data.remove(&key);
            }
        }
    }

    fn transmit(&self, payload: Vec<u8>) {
        crate::metrics::record_frame_transmitted(&self.name);
        let req = TransmitRequest {
            modulation: self.modulation,
            framing: self.framing,
            payload,
        };
        if let Err(e) = self.handle.tx.try_send(req) {
            warn!(port = %self.name, error = %e, "transmit channel full or disconnected");
        }
    }

    fn handle_indication(&mut self, key: &LinkKey, ind: Indication) {
        let remote = &key.0;
        let local = &key.1;
        match ind {
            Indication::Connect { remote: ref r } => {
                info!(port = %self.name, %r, %local, "link connected");
                self.last_data.insert(*key, Instant::now());
            }
            Indication::ConnectConfirm => {
                info!(port = %self.name, %remote, %local, "connection confirmed");
                self.last_data.insert(*key, Instant::now());
            }
            Indication::Disconnect { remote: ref r } => {
                info!(port = %self.name, %r, %local, "link disconnected");
            }
            Indication::DisconnectConfirm => {
                info!(port = %self.name, %remote, %local, "disconnect confirmed");
            }
            Indication::Data { ref data } => {
                info!(port = %self.name, %remote, %local, len = data.len(), "received data");
                self.last_data.insert(*key, Instant::now());
            }
            Indication::UnitData { ref data } => {
                info!(port = %self.name, %remote, %local, len = data.len(), "received UI data");
            }
            Indication::Error { code } => {
                warn!(port = %self.name, %remote, %local, %code, "link error");
            }
            Indication::DataRequestRejected { .. } => {
                warn!(port = %self.name, %remote, %local, "data request rejected");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Timer management
// ---------------------------------------------------------------------------

impl Port {
    fn apply_timer(&mut self, key: LinkKey, tc: TimerControl) {
        self.apply_timer_at(key, tc, Instant::now());
    }

    /// Timer application with explicit `now` for testability.
    fn apply_timer_at(&mut self, key: LinkKey, tc: TimerControl, now: Instant) {
        match tc {
            TimerControl::Start(id, dur) => {
                debug!(
                    port = %self.name, remote = %key.0, local = %key.1,
                    timer = %id, duration_ms = dur.as_millis() as u64, "timer start"
                );
                let seq = self.next_timer_seq();
                self.timers.insert((now + dur, seq), (key, id));
            }
            TimerControl::Stop(id) => {
                debug!(
                    port = %self.name, remote = %key.0, local = %key.1,
                    timer = %id, "timer stop"
                );
                self.cancel_timer(key, id);
            }
            TimerControl::Restart(id, dur) => {
                debug!(
                    port = %self.name, remote = %key.0, local = %key.1,
                    timer = %id, duration_ms = dur.as_millis() as u64, "timer restart"
                );
                self.cancel_timer(key, id);
                let seq = self.next_timer_seq();
                self.timers.insert((now + dur, seq), (key, id));
            }
        }
    }

    /// Remove all timer entries for the given link and timer ID.
    fn cancel_timer(&mut self, key: LinkKey, id: TimerId) {
        self.timers.retain(|_, (k, t)| !(*k == key && *t == id));
    }

    fn next_timer_seq(&mut self) -> u64 {
        let seq = self.timer_seq;
        self.timer_seq += 1;
        seq
    }

    fn fire_expired_timers(&mut self) {
        self.fire_expired_timers_at(Instant::now());
    }

    /// Fire timers with explicit `now` for testability.
    fn fire_expired_timers_at(&mut self, now: Instant) {
        // Collect expired entries to avoid borrow conflict.
        // All keys with deadline <= now (sequence u64::MAX covers all seqs at that instant).
        let expired: Vec<_> = self
            .timers
            .range(..=(now, u64::MAX))
            .map(|(&comp_key, &(key, timer_id))| (comp_key, key, timer_id))
            .collect();

        for (comp_key, key, timer_id) in expired {
            self.timers.remove(&comp_key);
            crate::metrics::record_timer_fire(&self.name, &timer_id.to_string());
            debug!(
                port = %self.name, remote = %key.0, local = %key.1,
                timer = %timer_id, "timer fired"
            );
            let event = match timer_id {
                TimerId::T1 => Event::T1Expired,
                TimerId::T2 => Event::T2Expired,
                TimerId::T3 => Event::T3Expired,
            };
            self.dispatch_link_event(key, event);
        }
    }

    fn nearest_timeout(&self) -> Duration {
        self.nearest_timeout_at(Instant::now())
    }

    /// Nearest timeout with explicit `now` for testability.
    fn nearest_timeout_at(&self, now: Instant) -> Duration {
        self.timers
            .keys()
            .next()
            .map(|&(deadline, _)| deadline.saturating_duration_since(now))
            .unwrap_or(Duration::MAX)
    }

    /// Disconnect links that have been idle (no user data) beyond kill_timeout.
    ///
    /// This is a daemon-level policy, not an AX.25 protocol timer.
    fn reap_idle_links(&mut self) {
        if self.kill_timeout.is_zero() {
            return; // disabled
        }
        let now = Instant::now();
        let stale: Vec<LinkKey> = self
            .last_data
            .iter()
            .filter(|(key, ts)| {
                now.duration_since(**ts) >= self.kill_timeout && self.links.contains_key(key)
            })
            .map(|(key, _)| *key)
            .collect();
        for key in stale {
            info!(
                port = %self.name, remote = %key.0, local = %key.1,
                "kill timer: disconnecting idle link"
            );
            self.dispatch_link_event(key, Event::DisconnectRequest);
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ax25::frame::UnnumberedKind;
    use protocol::ax25::state::TimerId;
    use protocol::station::Id;

    fn test_id(s: &str) -> Id {
        Id::try_from(s).unwrap()
    }

    /// Holds channel endpoints that must stay alive for the port to work.
    /// Dropping this struct cleanly disconnects both channels.
    struct TestChannels {
        _in_tx: crossbeam_channel::Sender<crate::modem::Frame>,
        out_rx: tokio::sync::mpsc::Receiver<TransmitRequest>,
    }

    fn test_port_channels() -> (Port, TestChannels) {
        let (in_tx, in_rx) = crossbeam_channel::bounded(16);
        let (out_tx, out_rx) = tokio::sync::mpsc::channel(16);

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

        let port = Port::new(
            &config,
            test_id("VK3XX"),
            vec![HamAddr::try_from_callsign("VK3XX").unwrap()],
            PortHandle {
                rx: in_rx,
                tx: out_tx,
            },
            Arc::new(AtomicBool::new(false)),
            BTreeMap::new(),
        );
        (
            port,
            TestChannels {
                _in_tx: in_tx,
                out_rx,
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

    // -- nearest_timeout --

    #[test]
    fn nearest_timeout_empty() {
        let (port, _ch) = test_port_channels();
        let now = Instant::now();
        assert_eq!(port.nearest_timeout_at(now), Duration::MAX);
    }

    #[test]
    fn nearest_timeout_with_timers() {
        let (mut port, _ch) = test_port_channels();
        let now = Instant::now();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T1, Duration::from_secs(5)),
            now,
        );
        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T3, Duration::from_secs(30)),
            now,
        );

        let timeout = port.nearest_timeout_at(now);
        assert_eq!(timeout, Duration::from_secs(5));
    }

    #[test]
    fn nearest_timeout_past_deadline() {
        let (mut port, _ch) = test_port_channels();
        let then = Instant::now();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T1, Duration::from_millis(10)),
            then,
        );

        // Check from well after the deadline.
        let now = then + Duration::from_secs(1);
        assert_eq!(port.nearest_timeout_at(now), Duration::ZERO);
    }

    // -- apply_timer --

    #[test]
    fn apply_timer_start() {
        let (mut port, _ch) = test_port_channels();
        let now = Instant::now();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T1, Duration::from_secs(3)),
            now,
        );
        assert_eq!(port.timers.len(), 1);

        let (&(deadline, _seq), &(k, t)) = port.timers.iter().next().unwrap();
        assert_eq!(deadline, now + Duration::from_secs(3));
        assert_eq!(k, key);
        assert_eq!(t, TimerId::T1);
    }

    #[test]
    fn apply_timer_stop() {
        let (mut port, _ch) = test_port_channels();
        let now = Instant::now();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T1, Duration::from_secs(3)),
            now,
        );
        assert_eq!(port.timers.len(), 1);

        port.apply_timer_at(key, TimerControl::Stop(TimerId::T1), now);
        assert!(port.timers.is_empty());
    }

    #[test]
    fn apply_timer_stop_preserves_other_timers() {
        let (mut port, _ch) = test_port_channels();
        let now = Instant::now();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T1, Duration::from_secs(3)),
            now,
        );
        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T3, Duration::from_secs(30)),
            now,
        );
        assert_eq!(port.timers.len(), 2);

        port.apply_timer_at(key, TimerControl::Stop(TimerId::T1), now);
        assert_eq!(port.timers.len(), 1);
        let (_, &(_, t)) = port.timers.iter().next().unwrap();
        assert_eq!(t, TimerId::T3);
    }

    #[test]
    fn apply_timer_restart() {
        let (mut port, _ch) = test_port_channels();
        let now = Instant::now();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T1, Duration::from_secs(3)),
            now,
        );

        let later = now + Duration::from_secs(1);
        port.apply_timer_at(
            key,
            TimerControl::Restart(TimerId::T1, Duration::from_secs(5)),
            later,
        );

        assert_eq!(port.timers.len(), 1);
        let (&(deadline, _seq), &(k, t)) = port.timers.iter().next().unwrap();
        assert_eq!(deadline, later + Duration::from_secs(5));
        assert_eq!(k, key);
        assert_eq!(t, TimerId::T1);
    }

    #[test]
    fn apply_timer_stop_only_matching_key() {
        let (mut port, _ch) = test_port_channels();
        let now = Instant::now();
        let key_a = (test_id("N7LEM"), test_id("VK3XX-1"));
        let key_b = (test_id("NJ7P"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key_a,
            TimerControl::Start(TimerId::T1, Duration::from_secs(3)),
            now,
        );
        port.apply_timer_at(
            key_b,
            TimerControl::Start(TimerId::T1, Duration::from_secs(5)),
            now,
        );
        assert_eq!(port.timers.len(), 2);

        port.apply_timer_at(key_a, TimerControl::Stop(TimerId::T1), now);
        assert_eq!(port.timers.len(), 1);
        let (_, &(k, _)) = port.timers.iter().next().unwrap();
        assert_eq!(k, key_b);
    }

    // -- fire_expired_timers --

    #[test]
    fn fire_expired_timers_none_expired() {
        let (mut port, _ch) = test_port_channels();
        let now = Instant::now();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T1, Duration::from_secs(30)),
            now,
        );

        port.fire_expired_timers_at(now + Duration::from_secs(1));
        // Timer still present (not expired).
        assert_eq!(port.timers.len(), 1);
    }

    #[test]
    fn fire_expired_timers_removes_expired() {
        let (mut port, _ch) = test_port_channels();
        let now = Instant::now();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T1, Duration::from_secs(3)),
            now,
        );

        // Fire after deadline. This will dispatch T1Expired to a Disconnected
        // link (no state machine for this key yet), which produces EMPTY effects.
        port.fire_expired_timers_at(now + Duration::from_secs(4));
        // Timer removed after firing.
        assert!(port.timers.is_empty());
    }

    #[test]
    fn fire_expired_timers_exact_deadline() {
        let (mut port, _ch) = test_port_channels();
        let now = Instant::now();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key,
            TimerControl::Start(TimerId::T1, Duration::from_secs(3)),
            now,
        );

        // Fire at exact deadline instant.
        port.fire_expired_timers_at(now + Duration::from_secs(3));
        assert!(port.timers.is_empty());
    }

    // -- process_effects --

    #[test]
    fn process_effects_empty() {
        let (mut port, _ch) = test_port_channels();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));
        port.process_effects(key, Effects::EMPTY);
        assert!(port.timers.is_empty());
    }

    #[test]
    fn process_effects_timer_start() {
        let (mut port, _ch) = test_port_channels();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        let effects = Effects {
            transmit: Transmit::None,
            timers: Timers::One(TimerControl::Start(TimerId::T1, Duration::from_secs(3))),
            indication: None,
        };
        port.process_effects(key, effects);
        assert_eq!(port.timers.len(), 1);
    }

    #[test]
    fn process_effects_two_timers() {
        let (mut port, _ch) = test_port_channels();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        let effects = Effects {
            transmit: Transmit::None,
            timers: Timers::Two(
                TimerControl::Start(TimerId::T1, Duration::from_secs(3)),
                TimerControl::Start(TimerId::T3, Duration::from_secs(30)),
            ),
            indication: None,
        };
        port.process_effects(key, effects);
        assert_eq!(port.timers.len(), 2);
    }

    #[test]
    fn process_effects_transmit_sends_to_channel() {
        let (_in_tx, in_rx) = crossbeam_channel::bounded(16);
        let (out_tx, mut out_rx) = tokio::sync::mpsc::channel(16);

        let config = PortConfig {
            name: "tx-test".into(),
            channel: "ch".into(),
            callsign: Some(test_id("VK3XX-1")),
            modulations: vec![Modulation::Afsk1200],
            framings: vec![Framing::Hdlc],
            default_modulation: Modulation::Afsk1200,
            default_framing: Framing::Hdlc,
            ax25: Ax25Params::default(),
            digipeat_aliases: vec![],
        };

        let mut port = Port::new(
            &config,
            test_id("VK3XX"),
            vec![],
            PortHandle {
                rx: in_rx,
                tx: out_tx,
            },
            Arc::new(AtomicBool::new(false)),
            BTreeMap::new(),
        );

        let key = (test_id("N7LEM"), test_id("VK3XX-1"));
        let frame = Frame::command_u(
            test_id("N7LEM"),
            test_id("VK3XX-1"),
            UnnumberedKind::Ua,
            protocol::ax25::Poll::NoPoll,
        );
        let expected_bytes = frame.encode();

        let effects = Effects {
            transmit: Transmit::Send(frame),
            timers: Timers::None,
            indication: None,
        };
        port.process_effects(key, effects);

        let req = out_rx.try_recv().unwrap();
        assert_eq!(req.payload, expected_bytes);
        assert_eq!(req.modulation, 1); // AFSK1200
        assert_eq!(req.framing, 1); // HDLC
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

    // -- params_from_config --

    #[test]
    fn params_from_default_config() {
        let ax25 = Ax25Params::default();
        let params = params_from_config(&ax25);
        let expected = NegotiatedParams::from_config(7, 256, ax25.t1, ax25.t2, ax25.t3, ax25.n2);
        assert_eq!(params, expected);
    }

    // -- Port::new --

    #[test]
    fn port_new_uses_port_callsign() {
        let (port, _ch) = test_port_channels();
        assert_eq!(port.local_id, test_id("VK3XX-1"));
    }

    #[test]
    fn port_new_falls_back_to_node_id() {
        let (_in_tx, in_rx) = crossbeam_channel::bounded(16);
        let (out_tx, _out_rx) = tokio::sync::mpsc::channel(16);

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

        let port = Port::new(
            &config,
            test_id("VK3XX"),
            vec![],
            PortHandle {
                rx: in_rx,
                tx: out_tx,
            },
            Arc::new(AtomicBool::new(false)),
            BTreeMap::new(),
        );
        assert_eq!(port.local_id, test_id("VK3XX"));
    }

    #[test]
    fn port_new_digipeat_ids_includes_local_and_aliases() {
        let (port, _ch) = test_port_channels();
        assert_eq!(port.digipeat_ids.len(), 2);
        assert_eq!(port.digipeat_ids[0], test_id("VK3XX-1"));
        assert_eq!(port.digipeat_ids[1], test_id("RELAY"));
    }

    // -- frame dispatch helpers --

    // -- dispatch_ax25 --

    #[test]
    fn sabm_for_us_produces_ua_response() {
        let (mut port, mut ch) = test_port_channels();

        // Peer sends SABM addressed to us.
        let sabm = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_ax25(sabm);

        // State machine should respond with UA.
        let req = ch.out_rx.try_recv().expect("expected UA response");
        let response = Frame::parse(&req.payload).expect("transmitted bytes must parse");
        assert_eq!(
            response.control(),
            &protocol::ax25::ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: protocol::ax25::PollFinal::Final(protocol::ax25::Final::Final),
            }
        );
        // Link should now be Connected.
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));
        assert!(port.links.contains_key(&key));
    }

    #[test]
    fn sabm_for_us_starts_t3_timer() {
        let (mut port, _ch) = test_port_channels();

        let sabm = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_ax25(sabm);

        // Accept_connection produces Timer(Start(T3, idle_timeout)).
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));
        let has_t3 = port
            .timers
            .values()
            .any(|(k, t)| *k == key && *t == TimerId::T3);
        assert!(has_t3, "T3 timer should be started after SABM accept");
    }

    #[test]
    fn frame_not_for_us_produces_nothing() {
        let (mut port, mut ch) = test_port_channels();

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
        assert!(port.links.is_empty(), "no link created");
    }

    #[test]
    fn dispatch_link_event_creates_link_on_demand() {
        let (mut port, _ch) = test_port_channels();

        let key = (test_id("N7LEM"), test_id("VK3XX-1"));
        assert!(!port.links.contains_key(&key));

        // SABM event on a non-existent link → Disconnected handles it.
        let sabm = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_link_event(key, Event::FrameReceived(sabm));

        assert!(port.links.contains_key(&key), "link should be created");
    }

    // -- handle_received_frame (raw bytes → classify → dispatch) --

    #[test]
    fn raw_ax25_sabm_classifies_and_dispatches() {
        let (mut port, mut ch) = test_port_channels();

        // Encode a SABM frame to raw bytes.
        let sabm = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        let raw = sabm.encode();

        // Feed raw bytes — should classify as AX.25 and dispatch.
        port.handle_received_frame(&raw);

        let req = ch
            .out_rx
            .try_recv()
            .expect("expected UA from state machine");
        let response = Frame::parse(&req.payload).expect("response must parse");
        assert_eq!(
            response.control(),
            &protocol::ax25::ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: protocol::ax25::PollFinal::Final(protocol::ax25::Final::Final),
            }
        );
    }

    #[test]
    fn raw_unrecognized_bytes_ignored() {
        let (mut port, mut ch) = test_port_channels();

        // Garbage bytes — should not panic or produce output.
        port.handle_received_frame(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);

        assert!(ch.out_rx.try_recv().is_err());
    }

    // -- ARNGLL dispatch --

    #[test]
    fn arngll_relay_produces_relayed_frame() {
        let (mut port, mut ch) = test_port_channels();

        // Build an ARNGLL data frame with relay = our hamaddr, direction Inbound.
        // Construct via parse round-trip since FrameInfo fields are pub(crate).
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

    // -- timer collision --

    #[test]
    fn timer_collision_both_preserved() {
        // Two different links start T1 at the exact same instant.
        let (mut port, _) = test_port_channels();
        let now = Instant::now();
        let key_a = (test_id("AAA"), test_id("VK3XX-1"));
        let key_b = (test_id("BBB"), test_id("VK3XX-1"));

        port.apply_timer_at(
            key_a,
            TimerControl::Start(TimerId::T1, Duration::from_secs(5)),
            now,
        );
        port.apply_timer_at(
            key_b,
            TimerControl::Start(TimerId::T1, Duration::from_secs(5)),
            now,
        );

        assert_eq!(port.timers.len(), 2, "both timers must be stored");
    }

    // -- link lifecycle --

    #[test]
    fn link_lifecycle_connect_then_disconnect() {
        let (mut port, mut ch) = test_port_channels();

        // 1. SABM from peer → UA response, link becomes Connected.
        let sabm = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_ax25(sabm);

        let key = (test_id("N7LEM"), test_id("VK3XX-1"));
        assert!(
            port.links.contains_key(&key),
            "link should exist after SABM"
        );
        // Drain the UA response.
        let _ = ch.out_rx.try_recv();

        // 2. DISC from peer → UA response, link cleaned up.
        let disc = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Disc,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_ax25(disc);

        // UA sent in response.
        let req = ch.out_rx.try_recv().expect("expected UA for DISC");
        let response = Frame::parse(&req.payload).unwrap();
        assert_eq!(
            response.control(),
            &protocol::ax25::ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: protocol::ax25::PollFinal::Final(protocol::ax25::Final::Final),
            }
        );

        // Link and context cleaned up after disconnect indication.
        assert!(
            !port.links.contains_key(&key),
            "link should be removed after DISC"
        );
        assert!(
            !port.contexts.contains_key(&key),
            "context should be removed"
        );
        // Timers for this link cleaned up.
        let has_timers = port.timers.values().any(|(k, _)| *k == key);
        assert!(!has_timers, "timers should be removed after disconnect");
    }

    // -- multiple concurrent links --

    #[test]
    fn multiple_links_independent() {
        let (mut port, mut ch) = test_port_channels();

        // Two peers connect simultaneously.
        let sabm_a = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("AAA"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        let sabm_b = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("BBB"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );

        port.dispatch_ax25(sabm_a);
        port.dispatch_ax25(sabm_b);

        let key_a = (test_id("AAA"), test_id("VK3XX-1"));
        let key_b = (test_id("BBB"), test_id("VK3XX-1"));

        assert!(port.links.contains_key(&key_a));
        assert!(port.links.contains_key(&key_b));
        assert_eq!(port.links.len(), 2);

        // Both should have produced UA responses.
        let _ = ch.out_rx.try_recv().expect("UA for AAA");
        let _ = ch.out_rx.try_recv().expect("UA for BBB");
    }

    // -- run loop integration --

    #[test]
    fn run_loop_processes_frame_from_channel() {
        let (in_tx, in_rx) = crossbeam_channel::bounded(16);
        let (out_tx, mut out_rx) = tokio::sync::mpsc::channel(16);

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

        let mut port = Port::new(
            &config,
            test_id("VK3XX"),
            vec![],
            PortHandle {
                rx: in_rx,
                tx: out_tx,
            },
            Arc::new(AtomicBool::new(false)),
            BTreeMap::new(),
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

        // Run the loop — it processes the frame then exits on disconnect.
        port.run();

        // UA should have been sent.
        let req = out_rx.try_recv().expect("expected UA from run loop");
        let response = Frame::parse(&req.payload).unwrap();
        assert_eq!(
            response.control(),
            &protocol::ax25::ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: protocol::ax25::PollFinal::Final(protocol::ax25::Final::Final),
            }
        );
    }

    // -- fire_expired_timers integration --

    #[test]
    fn fire_timer_dispatches_to_state_machine() {
        let (mut port, mut ch) = test_port_channels();

        // Set up a connected link first (via SABM).
        let sabm = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_ax25(sabm);
        let _ = ch.out_rx.try_recv(); // drain UA

        let key = (test_id("N7LEM"), test_id("VK3XX-1"));
        assert!(port.links.contains_key(&key));

        // Clear existing timers and manually set a T3 expiry in the past.
        port.timers.clear();
        let past = Instant::now() - Duration::from_secs(1);
        let seq = port.next_timer_seq();
        port.timers.insert((past, seq), (key, TimerId::T3));

        // Fire — T3 expired on a Connected link → enters TimerRecovery,
        // sends RR P=1 enquiry.
        port.fire_expired_timers();

        assert!(
            port.timers.values().all(|(_, t)| *t != TimerId::T3),
            "expired T3 should be removed"
        );

        // The state machine should have produced a transmit (RR enquiry).
        let req = ch
            .out_rx
            .try_recv()
            .expect("expected RR enquiry after T3 expiry");
        assert!(!req.payload.is_empty());
    }

    // -- stale link/context reaping --

    #[test]
    fn disconnected_link_not_stored() {
        // A Disconnected link should never accumulate in the links map.
        // When dispatch_link_event handles an event that leaves the link
        // Disconnected, it should not be re-inserted.
        let (mut port, _ch) = test_port_channels();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        // Dispatch a frame to a non-existent link (creates Disconnected).
        // A DM response to an unsolicited frame returns Disconnected.
        let frame = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Dm,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_link_event(key, Event::FrameReceived(frame));

        assert!(
            !port.links.contains_key(&key),
            "Disconnected link should not be stored"
        );
    }

    #[test]
    fn disconnected_link_context_reaped() {
        // When a link returns to Disconnected, its context should be
        // cleaned up to prevent memory leaks.
        let (mut port, _ch) = test_port_channels();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        let frame = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Dm,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_link_event(key, Event::FrameReceived(frame));

        assert!(
            !port.contexts.contains_key(&key),
            "context for Disconnected link should be reaped"
        );
    }

    #[test]
    fn graceful_shutdown_sends_disc() {
        // After establishing a connected link, graceful_shutdown should
        // send a DISC frame for each active link.
        let (mut port, mut ch) = test_port_channels();
        let key = (test_id("N7LEM"), test_id("VK3XX-1"));

        // Establish a connected link by sending a SABM.
        let sabm = Frame::command_u(
            test_id("VK3XX-1"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        port.dispatch_link_event(key, Event::FrameReceived(sabm));

        // Drain the UA response from the connect.
        let _ = ch.out_rx.try_recv();

        assert!(port.links.contains_key(&key), "link should be Connected");

        // Trigger graceful shutdown.
        port.graceful_shutdown();

        // A DISC frame should be transmitted.
        let req = ch
            .out_rx
            .try_recv()
            .expect("expected DISC frame from graceful shutdown");
        assert!(!req.payload.is_empty());

        // Link should be cleaned up (AwaitingRelease or Disconnected).
        // Either way, the shutdown initiated the disconnect process.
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
