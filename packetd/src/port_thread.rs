// SPDX-License-Identifier: ISC

//! Per-port thread event loop.
//!
//! Each radio port runs in its own OS thread with a synchronous
//! crossbeam `select!` loop.  The port is a thin dispatcher: it
//! classifies received frames and routes them to link threads via
//! the [`switch::Handle`], and transmits outbound bytes from link
//! threads to the modem.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tracing::{debug, info, trace, warn};
use urf::arngll::link::Framing;

use crate::busy;
use crate::dama::{self, Departure, Sending};
use crate::modem_adapter::{PortHandle, TransmitRequest};
use crate::port::{Leaving, Mac, Num, Waits};
use crate::switch;

/// Port-side connection to the switch: the shared routing table and
/// a channel for receiving frames from link threads to transmit.
pub(crate) struct SwitchPort {
    pub(crate) switch: switch::Handle,
    pub(crate) port_rx: crossbeam_channel::Receiver<Leaving>,
}

/// Per-port thread state.
///
/// The port is a thin I/O wrapper: modem handle, switch connection,
/// and shutdown flag.  All identity and link parameters live on the
/// [`Mac`], which the port owns and shares with the switch.
pub(crate) struct Port {
    /// Opaque port identifier for switch routing.
    port_id: Num,
    /// MAC sublayer — port identity, link params, transmit channel.
    mac: Arc<Mac>,
    /// Modem communication channels.
    handle: PortHandle,
    /// Shared routing table for frame dispatch.
    switch: switch::Handle,
    /// Frames from link threads to transmit on the modem.
    port_rx: crossbeam_channel::Receiver<Leaving>,
    from_masters: crossbeam_channel::Receiver<dama::Report>,
    sending: Sending,
    /// Shutdown flag (set by signal handler).
    shutdown: Arc<AtomicBool>,
}

/// How often to check the shutdown flag when the select loop is idle.
const SHUTDOWN_CHECK_INTERVAL: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

impl Port {
    /// Create a new port thread state.
    ///
    /// The port takes ownership of the [`Mac`] (via `Arc`) which holds
    /// all identity and link parameters.  The same `Arc<Mac>` is shared
    /// with the switch for frame routing.
    pub(crate) fn new(
        port_id: Num,
        mac: Arc<Mac>,
        handle: PortHandle,
        shutdown: Arc<AtomicBool>,
        switch_port: SwitchPort,
    ) -> Self {
        Self {
            port_id,
            from_masters: mac.dama_reports(),
            sending: Sending::default(),
            mac,
            handle,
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
            let idle = self
                .until_beacon()
                .into_iter()
                .chain(self.switch.until_hellos(self.port_id, Instant::now()))
                .fold(SHUTDOWN_CHECK_INTERVAL, Duration::min);
            crossbeam_channel::select! {
                recv(self.handle.rx) -> result => {
                    if let Ok(frame) = result {
                        let reception = crate::link_mode::reception(&frame);
                        self.switch.route_frame_at(
                            self.port_id,
                            &frame.payload,
                            reception,
                            Instant::now(),
                        );
                    } else {
                        info!(port = %self.mac.name(), "modem channel disconnected");
                        break;
                    }
                }
                recv(self.port_rx) -> result => {
                    if let Ok(leaving) = result {
                        self.hand_over(leaving);
                    }
                }
                recv(self.from_masters) -> result => {
                    if let Ok(report) = result {
                        self.hear(report);
                    }
                }
                recv(self.handle.channel_rx) -> result => {
                    if let Ok(report) = result {
                        self.hear_of_channel(report);
                    }
                }
                recv(self.handle.modes_rx) -> result => {
                    if let Ok(modes) = result {
                        self.switch.modem_lists(self.port_id, modes);
                    }
                }
                default(idle) => {}
            }
            self.switch.announcements_lapse(self.port_id, Instant::now());
            self.send_due_beacon();
            self.switch.say_due_hellos(self.port_id, Instant::now());
            if self.shutdown.load(Ordering::Relaxed) {
                // Graceful shutdown is now handled by link threads.
                self.hear_from_masters();
                while let Ok(leaving) = self.port_rx.try_recv() {
                    self.hand_over(leaving);
                }
                break;
            }
        }
    }

    fn hear_of_channel(&self, report: busy::Report) {
        if self.mac.hears_of_channel(report, Instant::now()) {
            self.switch.channel_clear(self.port_id);
        }
    }

    fn hand_over(&mut self, leaving: Leaving) {
        self.hear_from_masters();
        if let Some(departure) = self.sending.hand_over(leaving) {
            self.transmit_to_modem(departure);
        } else {
            trace!(port = %self.mac.name(), "frame held for the DAMA master's next poll");
            self.hear_of_channel(busy::Report::Holding(true));
        }
    }

    fn hear_from_masters(&mut self) {
        while let Ok(report) = self.from_masters.try_recv() {
            self.hear(report);
        }
    }

    fn hear(&mut self, report: dama::Report) {
        let went_in_turns = self.sending.goes_in_turns();
        for departure in self.sending.hear(report) {
            self.transmit_to_modem(departure);
        }
        match (went_in_turns, self.sending.goes_in_turns()) {
            (false, true) => {
                info!(port = %self.mac.name(), "a DAMA master polls this station; the port sends only in its turns");
            }
            (true, false) => {
                info!(port = %self.mac.name(), "no DAMA master polls this station now; the port sends by carrier sense");
            }
            _ => {}
        }
        self.hear_of_channel(busy::Report::Holding(self.sending.is_holding()));
    }

    fn until_beacon(&self) -> Option<Duration> {
        if !self.switch.ports_started() {
            return None;
        }
        self.mac.beacons().until_due(Instant::now())
    }

    fn send_due_beacon(&self) {
        if !self.switch.ports_started() {
            return;
        }
        let due = self.mac.beacons().due(Instant::now(), self.mac.hamaddr());
        let Some((beacon, says)) = due else {
            return;
        };
        let sent = self.mac.arngll_from_us(&beacon, &says).and_then(|beacon| {
            beacon.send(|frame| {
                self.switch.transmit_arngll(self.port_id, frame, None, Framing::Hdlc);
            })
        });
        if let Err(refused) = sent {
            warn!(port = %self.mac.name(), %refused, "ARNGLL: beacon not sent");
        }
    }

    /// Wrap raw bytes in a TransmitRequest and send to the modem.
    fn transmit_to_modem(&self, departure: Departure) {
        let Departure { leaving, skip_persistence } = departure;
        if let Some(reason) = leaving.waits.dropped_at(Instant::now()) {
            crate::metrics::record_frame_dropped(reason);
            debug!(port = %self.mac.name(), reason, "frame dropped: it waited too long to go out");
            return;
        }
        let place = match self.handle.tx.try_reserve() {
            Ok(place) => place,
            Err(e) => {
                warn!(port = %self.mac.name(), error = %e, "modem transmit channel full or disconnected");
                return;
            }
        };
        self.switch.transmitted((self.port_id, &self.mac), &leaving);
        let Leaving { frame, modulus: _, mode, link, waits } = leaving;
        let (modulation, framing) = crate::link_mode::asked(mode);
        let went_out = match waits {
            Waits::HelloUntil { went_out, .. } => Some(went_out),
            Waits::AsLongAsItTakes | Waits::SentOnUntil(_) => None,
        };
        place.send(TransmitRequest {
            modulation,
            framing,
            payload: frame,
            skip_persistence,
            link,
            went_out,
        });
    }
}

#[cfg(test)]
mod tests;
