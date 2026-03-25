//! Per-link thread state.
//!
//! Each AX.25 data-link connection runs in its own OS thread.
//! The thread receives frames from the switch dispatcher and
//! drives the link state machine, timer store, and transmit path.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use tracing::{debug, info, trace, warn};

use protocol::ax25::Frame;
use protocol::ax25::link::{Event, Link};
use protocol::ax25::state::{
    Disconnected, Effects, Indication, LinkContext, TimerControl, TimerId, Timers, Transmit,
};

use crate::switch::{LinkKey, LinkParams, SwitchCommand, SwitchHandle};

/// How often to check for channel disconnect when no timers are pending.
const SHUTDOWN_CHECK: Duration = Duration::from_secs(1);

/// Per-link thread state.
pub(crate) struct LinkThread {
    /// Link key: (remote, local) station IDs.
    key: LinkKey,
    /// Which port this link lives on (for transmit routing).
    port_name: String,
    /// AX.25 link state machine.
    link: Link,
    /// Link context (params, RTT estimator, version override).
    ctx: LinkContext,
    /// Receive frames from the switch/port dispatcher.
    frame_rx: crossbeam_channel::Receiver<Frame>,
    /// Shared switch handle for transmitting and management.
    switch: SwitchHandle,
    /// Timer store: (deadline, seq) -> TimerId.
    /// Single-link, so no LinkKey needed in the value.
    timers: BTreeMap<(Instant, u64), TimerId>,
    /// Monotonic counter for timer insertion order.
    timer_seq: u64,
    /// Last time user data was received (kill timer tracking).
    last_data: Option<Instant>,
    /// Kill timer duration (0 = disabled).
    kill_timeout: Duration,
}

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

impl LinkThread {
    /// Construct a new link thread for a single AX.25 connection.
    ///
    /// The `key` is (remote, local) — `LinkContext` takes (local, remote).
    pub(crate) fn new(
        key: LinkKey,
        port_name: String,
        frame_rx: crossbeam_channel::Receiver<Frame>,
        link_params: LinkParams,
        switch: SwitchHandle,
    ) -> Self {
        let ctx = LinkContext::new(key.1, key.0, link_params.params, link_params.baud_rate)
            .with_version_override(link_params.version_override);

        Self {
            key,
            port_name,
            link: Link::Disconnected(Disconnected),
            ctx,
            frame_rx,
            switch,
            timers: BTreeMap::new(),
            timer_seq: 0,
            last_data: None,
            kill_timeout: link_params.kill_timeout,
        }
    }

    /// The port this link is associated with.
    pub(crate) fn port_name(&self) -> &str {
        &self.port_name
    }

    /// The (remote, local) key identifying this link.
    pub(crate) fn key(&self) -> &LinkKey {
        &self.key
    }
}

// ---------------------------------------------------------------------------
// Event loop
// ---------------------------------------------------------------------------

impl LinkThread {
    /// Main event loop — blocks until the frame channel disconnects.
    ///
    /// On exit, notifies the switch via `SwitchCommand::LinkDown`.
    pub(crate) fn run(&mut self) {
        loop {
            let timeout = self.nearest_timeout().min(SHUTDOWN_CHECK);
            crossbeam_channel::select! {
                recv(self.frame_rx) -> result => {
                    match result {
                        Ok(frame) => self.handle_frame(frame),
                        Err(_) => {
                            // Channel disconnected — graceful shutdown.
                            self.graceful_shutdown();
                            break;
                        }
                    }
                }
                default(timeout) => {
                    self.fire_expired_timers();
                    self.reap_if_idle();
                }
            }
        }
        // Notify switch that this link is done.
        let _ = self
            .switch
            .mgmt()
            .try_send(SwitchCommand::LinkDown { key: self.key });
    }

    /// Process one event (non-blocking).  Returns `false` if the
    /// frame channel is disconnected.  Intended for tests.
    #[cfg(test)]
    fn process_one(&mut self) -> bool {
        match self.frame_rx.try_recv() {
            Ok(frame) => {
                self.handle_frame(frame);
                true
            }
            Err(crossbeam_channel::TryRecvError::Empty) => true,
            Err(crossbeam_channel::TryRecvError::Disconnected) => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Frame and event dispatch
// ---------------------------------------------------------------------------

impl LinkThread {
    /// Wrap a received frame in an Event and dispatch it.
    fn handle_frame(&mut self, frame: Frame) {
        self.handle_event(Event::FrameReceived(frame));
    }

    /// Core dispatch: drive the link state machine with an event.
    ///
    /// Takes ownership of `self.link` (temporarily replacing with
    /// Disconnected), calls `Link::handle`, processes effects, and
    /// stores the new link state.
    fn handle_event(&mut self, event: Event) {
        let link = std::mem::replace(&mut self.link, Link::Disconnected(Disconnected));
        let was_disconnected = matches!(link, Link::Disconnected(_));

        trace!(
            port = %self.port_name, remote = %self.key.0, local = %self.key.1,
            state = %link, event = %event, "dispatching link event"
        );

        let (new_link, effects) = link.handle(&mut self.ctx, event);

        if effects == Effects::EMPTY {
            trace!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                state = %new_link, "event had no effect"
            );
        }

        // Track transitions out of Disconnected (new connection).
        if was_disconnected && !matches!(new_link, Link::Disconnected(_)) {
            crate::metrics::record_link_created(&self.port_name);
        }

        self.link = new_link;
        self.process_effects(effects);
    }

    /// Send a DisconnectRequest through the state machine so DISC
    /// is transmitted before the thread exits.
    fn graceful_shutdown(&mut self) {
        if !matches!(self.link, Link::Disconnected(_)) {
            debug!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                "graceful shutdown — sending DisconnectRequest"
            );
            self.handle_event(Event::DisconnectRequest);
        }
    }

    /// Kill timer: disconnect if no user data for `kill_timeout`.
    fn reap_if_idle(&mut self) {
        if self.kill_timeout.is_zero() {
            return;
        }
        if matches!(self.link, Link::Disconnected(_)) {
            return;
        }
        let now = Instant::now();
        let stale = match self.last_data {
            Some(ts) => now.duration_since(ts) >= self.kill_timeout,
            None => false,
        };
        if stale {
            info!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                "kill timer: disconnecting idle link"
            );
            self.handle_event(Event::DisconnectRequest);
        }
    }
}

// ---------------------------------------------------------------------------
// Effects processing
// ---------------------------------------------------------------------------

impl LinkThread {
    fn process_effects(&mut self, effects: Effects) {
        match effects.transmit {
            Transmit::Send(frame) => {
                crate::metrics::record_frame_transmitted(&self.port_name);
                self.switch
                    .transmit_on_port(&self.port_name, frame.encode().into());
            }
            Transmit::Retransmit(frames) => {
                for frame in frames {
                    crate::metrics::record_frame_transmitted(&self.port_name);
                    self.switch
                        .transmit_on_port(&self.port_name, frame.encode().into());
                }
            }
            Transmit::None => {}
        }

        match effects.timers {
            Timers::One(tc) => self.apply_timer(tc),
            Timers::Two(tc1, tc2) => {
                self.apply_timer(tc1);
                self.apply_timer(tc2);
            }
            Timers::None => {}
        }

        if let Some(indication) = effects.indication {
            let is_teardown = indication.is_terminal();
            self.handle_indication(indication);

            if is_teardown {
                crate::metrics::record_link_torn_down(&self.port_name);
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    "link teardown — clearing timers"
                );
                self.timers.clear();
                self.last_data = None;
            }
        }
    }

    fn handle_indication(&mut self, ind: Indication) {
        let remote = &self.key.0;
        let local = &self.key.1;
        match ind {
            Indication::Connect { remote: ref r } => {
                info!(port = %self.port_name, %r, %local, "link connected");
                self.last_data = Some(Instant::now());
            }
            Indication::ConnectConfirm => {
                info!(port = %self.port_name, %remote, %local, "connection confirmed");
                self.last_data = Some(Instant::now());
            }
            Indication::Disconnect { remote: ref r } => {
                info!(port = %self.port_name, %r, %local, "link disconnected");
            }
            Indication::DisconnectConfirm => {
                info!(port = %self.port_name, %remote, %local, "disconnect confirmed");
            }
            Indication::Data { ref data } => {
                info!(
                    port = %self.port_name, %remote, %local,
                    len = data.len(), "received data"
                );
                self.last_data = Some(Instant::now());
            }
            Indication::UnitData { ref data } => {
                info!(
                    port = %self.port_name, %remote, %local,
                    len = data.len(), "received UI data"
                );
            }
            Indication::Error { code } => {
                warn!(port = %self.port_name, %remote, %local, %code, "link error");
            }
            Indication::DataRequestRejected { .. } => {
                warn!(port = %self.port_name, %remote, %local, "data request rejected");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Timer management
// ---------------------------------------------------------------------------

impl LinkThread {
    fn apply_timer(&mut self, tc: TimerControl) {
        self.apply_timer_at(tc, Instant::now());
    }

    /// Timer application with explicit `now` for testability.
    fn apply_timer_at(&mut self, tc: TimerControl, now: Instant) {
        match tc {
            TimerControl::Start(id, dur) => {
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    timer = %id, duration_ms = dur.as_millis() as u64, "timer start"
                );
                let seq = self.next_timer_seq();
                self.timers.insert((now + dur, seq), id);
            }
            TimerControl::Stop(id) => {
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    timer = %id, "timer stop"
                );
                self.cancel_timer(id);
            }
            TimerControl::Restart(id, dur) => {
                debug!(
                    port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                    timer = %id, duration_ms = dur.as_millis() as u64, "timer restart"
                );
                self.cancel_timer(id);
                let seq = self.next_timer_seq();
                self.timers.insert((now + dur, seq), id);
            }
        }
    }

    /// Remove all timer entries with the given ID.
    fn cancel_timer(&mut self, id: TimerId) {
        self.timers.retain(|_, t| *t != id);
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
        let expired: Vec<_> = self
            .timers
            .range(..=(now, u64::MAX))
            .map(|(&comp_key, &timer_id)| (comp_key, timer_id))
            .collect();

        for (comp_key, timer_id) in expired {
            self.timers.remove(&comp_key);
            crate::metrics::record_timer_fire(&self.port_name, &timer_id.to_string());
            debug!(
                port = %self.port_name, remote = %self.key.0, local = %self.key.1,
                timer = %timer_id, "timer fired"
            );
            let event = match timer_id {
                TimerId::T1 => Event::T1Expired,
                TimerId::T2 => Event::T2Expired,
                TimerId::T3 => Event::T3Expired,
            };
            self.handle_event(event);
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
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use bytes::Bytes;
    use protocol::ax25::frame::UnnumberedKind;
    use protocol::ax25::state::NegotiatedParams;
    use protocol::ax25::{Poll, VersionOverride};
    use protocol::station;

    use super::*;
    use crate::switch::LinkParams;

    fn test_id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    /// Build a LinkThread with a "vhf" port and return the frame_tx sender
    /// plus the port's receive channel (where transmitted bytes appear).
    fn test_link_thread() -> (
        LinkThread,
        crossbeam_channel::Sender<Frame>,
        crossbeam_channel::Receiver<Bytes>,
        crossbeam_channel::Receiver<SwitchCommand>,
    ) {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        ports.insert("vhf".to_owned(), port_tx);
        let switch = SwitchHandle::new(Arc::new(ports), mgmt_tx);
        let (frame_tx, frame_rx) = crossbeam_channel::unbounded();
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        let link_params = LinkParams {
            params: NegotiatedParams::from_config(
                4,
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
            ),
            baud_rate: 1200,
            kill_timeout: Duration::from_secs(600),
            version_override: VersionOverride::Auto,
        };

        let lt = LinkThread::new(key, "vhf".into(), frame_rx, link_params, switch);
        (lt, frame_tx, port_rx, mgmt_rx)
    }

    /// Create a SABM command frame: N7LEM -> NJ7P.
    fn sabm_frame() -> Frame {
        Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            UnnumberedKind::Sabm,
            Poll::Poll,
        )
    }

    #[test]
    fn link_thread_construction() {
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::bounded(16);
        let ports = Arc::new(BTreeMap::new());
        let switch = SwitchHandle::new(ports, mgmt_tx);
        let (_frame_tx, frame_rx) = crossbeam_channel::bounded(16);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        let link_params = LinkParams {
            params: NegotiatedParams::from_config(
                4,
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
            ),
            baud_rate: 1200,
            kill_timeout: Duration::from_secs(600),
            version_override: VersionOverride::Auto,
        };

        let lt = LinkThread::new(key, "vhf".into(), frame_rx, link_params, switch);

        assert_eq!(lt.port_name(), "vhf");
        assert_eq!(*lt.key(), key);
    }

    #[test]
    fn link_thread_processes_sabm() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

        // Send SABM (peer wants to connect).
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());

        // Link should have sent a UA response on the port channel.
        let response_bytes = port_rx.try_recv().expect("expected UA on port channel");
        let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");

        // UA is an unnumbered response.
        assert!(
            matches!(
                response.control(),
                protocol::ax25::frame::ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            ),
            "expected UA response, got {:?}",
            response.control()
        );

        // Link should now be Connected (not Disconnected).
        assert!(
            !matches!(lt.link, Link::Disconnected(_)),
            "link should be connected after SABM"
        );
    }

    #[test]
    fn link_thread_timer_fires() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

        // Establish connection via SABM.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());

        // Drain the UA response.
        let _ = port_rx.try_recv();

        // T3 timer should be set after connection.  Find its deadline.
        assert!(!lt.timers.is_empty(), "T3 timer should exist after connect");
        let has_t3 = lt.timers.values().any(|t| *t == TimerId::T3);
        assert!(has_t3, "T3 timer should be started after SABM accept");

        // Fire T3 by advancing past its deadline.
        // T3 = 180s, matching from_config above.
        let t3_duration = Duration::from_secs(180);
        let now = Instant::now() + t3_duration + Duration::from_millis(1);
        lt.fire_expired_timers_at(now);

        // T3 expiry should produce an RR enquiry (P=1).
        let response_bytes = port_rx
            .try_recv()
            .expect("expected RR enquiry after T3 expiry");
        let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");
        assert!(
            matches!(
                response.control(),
                protocol::ax25::frame::ControlField::S {
                    kind: protocol::ax25::frame::SupervisoryKind::Rr,
                    ..
                }
            ),
            "expected RR enquiry after T3, got {:?}",
            response.control()
        );
    }

    #[test]
    fn link_thread_graceful_shutdown_sends_disc() {
        let (mut lt, frame_tx, port_rx, _mgmt_rx) = test_link_thread();

        // Establish connection via SABM.
        frame_tx.send(sabm_frame()).unwrap();
        assert!(lt.process_one());

        // Drain the UA response.
        let _ = port_rx.try_recv();

        // Graceful shutdown should send DISC.
        lt.graceful_shutdown();

        let response_bytes = port_rx
            .try_recv()
            .expect("expected DISC after graceful shutdown");
        let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");
        assert!(
            matches!(
                response.control(),
                protocol::ax25::frame::ControlField::U {
                    kind: UnnumberedKind::Disc,
                    ..
                }
            ),
            "expected DISC frame, got {:?}",
            response.control()
        );
    }
}
