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

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use lru::LruCache;
use tracing::{info, warn};

use urf::types::station;

use crate::config::{Framing, Medium, Modulation, PortConfig};
use crate::modem_adapter::{PortHandle, TransmitRequest};
use crate::port::{Mac, Num};
use crate::switch;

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
    port_id: Num,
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
    modulation: modem_api::Modulation,
    framing: modem_api::Framing,
}

/// How often to check the shutdown flag when the select loop is idle.
const SHUTDOWN_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// How many stations a port remembers hearing, and how.
const HEARD_STATIONS: NonZeroUsize = NonZeroUsize::new(256).unwrap();

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

impl From<Modulation> for modem_api::Modulation {
    fn from(m: Modulation) -> Self {
        match m {
            Modulation::Afsk1200 => Self::Afsk1200,
            Modulation::G3ruh9600 => Self::G3ruh9600,
            Modulation::Qpsk => Self::Qpsk,
            Modulation::Oqpsk => Self::Oqpsk,
        }
    }
}

impl From<Framing> for modem_api::Framing {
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
        Medium::Radio { modulation, framing } => Some((*modulation, *framing)),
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
        port_id: Num,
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
    fn note_heard(&mut self, frame: &modem_api::Frame) {
        let (modulation, framing) = (frame.modulation(), frame.framing());
        if modulation == modem_api::Modulation::Unknown && framing == modem_api::Framing::Unknown {
            return;
        }
        let Ok(addressed) = protocol::ax25::Addressed::parse(&frame.payload) else {
            return;
        };
        self.heard.put(*addressed.src_id(), Heard { modulation, framing });
    }

    /// How to send `bytes`: the way the station it is addressed to
    /// was last heard, and the port's own choice for whatever that
    /// left unsaid or for a station never heard.
    fn how_to_send(&self, bytes: &[u8]) -> (modem_api::Modulation, modem_api::Framing) {
        use modem_api::{Framing as Wire, Modulation as Mod};
        let heard = protocol::ax25::Addressed::parse(bytes)
            .ok()
            .and_then(|addressed| self.heard.peek(addressed.dst_id()));
        let (modulation, framing) =
            self.transmission.map_or((Mod::Unknown, Wire::Unknown), |(modulation, framing)| {
                (modulation.into(), framing.into())
            });
        match heard {
            Some(h) => (
                if h.modulation == Mod::Unknown { modulation } else { h.modulation },
                if h.framing == Wire::Unknown { framing } else { h.framing },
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
                .map_or(SHUTDOWN_CHECK_INTERVAL, |until| until.min(SHUTDOWN_CHECK_INTERVAL));
            crossbeam_channel::select! {
                recv(self.handle.rx) -> result => {
                    if let Ok(frame) = result {
                        self.note_heard(&frame);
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
                    if let Ok(bytes) = result {
                        self.transmit_to_modem(bytes);
                    }
                }
                recv(self.handle.dcd_rx) -> result => {
                    if let Ok(active) = result {
                        self.mac.set_dcd(active);
                    }
                }
                default(idle) => {}
            }
            if let Some((beacon, says)) =
                self.mac.hamaddr().and_then(|from| self.mac.beacons().due(Instant::now(), from))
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
        let req = TransmitRequest { modulation, framing, payload: bytes };
        if let Err(e) = self.handle.tx.try_send(req) {
            warn!(port = %self.mac.name(), error = %e, "modem transmit channel full or disconnected");
        }
    }
}

#[cfg(test)]
mod tests;
