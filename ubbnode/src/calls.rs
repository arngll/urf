// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;
use tokio_util::task::TaskTracker;

use urf::circuit::Circuit;
use urf::packetd::{Protocol as Packetd, ProtocolError};
use urf::session::Established;
use urf::station::{self, Callsign, Ssid};
use urf::transport::{Address, Called, Endpoint};
use urf_config::destinations::Destinations;
use userd_client::sessions::{self, PlacedCall, Seat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transmit {
    Proved,
    Unproved,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("{0} has not proved they may transmit")]
    NotProved(station::Id),
    #[error("every SSID of {0} is in use")]
    NoneFree(Callsign),
}

#[derive(Debug, thiserror::Error)]
pub enum Unplaced {
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error(transparent)]
    Failed(#[from] ProtocolError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sources {
    callsign: Callsign,
    in_order: Vec<station::Id>,
}

pub(crate) fn sources(
    caller: station::Id,
    transmit: Transmit,
    own: &BTreeSet<station::Id>,
) -> Result<Sources, Refused> {
    if transmit == Transmit::Unproved {
        return Err(Refused::NotProved(caller));
    }
    let flipped = caller.ssid().flipped();
    let others = (0..=15).rev().filter_map(Ssid::from_repr).filter(|ssid| *ssid != flipped);
    let in_order = std::iter::once(flipped)
        .chain(others)
        .map(|ssid| caller.with_ssid(ssid))
        .filter(|id| *id != caller && !own.contains(id))
        .collect();
    Ok(Sources { callsign: caller.callsign(), in_order })
}

impl Sources {
    pub(crate) fn free(&self, in_use: &BTreeSet<station::Id>) -> Result<station::Id, Refused> {
        let free = self.in_order.iter().find(|id| !in_use.contains(id));
        free.copied().ok_or(Refused::NoneFree(self.callsign))
    }
}

fn station_called(to: &Called) -> Option<station::Id> {
    match to {
        Called::Ax25 { dst, .. } | Called::Netrom { dst } => Some(*dst),
        Called::Rose { called, .. } => *called,
    }
}

pub(crate) fn own_addresses(
    config: &urf_config::Config,
) -> Result<BTreeSet<station::Id>, urf_config::destinations::Error> {
    let destinations = Destinations::from_config(config)?;
    let mut own: BTreeSet<_> = destinations.ids().map(|(id, _)| *id).collect();
    own.insert(config.station.id);
    own.extend(config.node_ax25_address().copied());
    own.extend(config.netrom.as_ref().map(|netrom| netrom.id));
    Ok(own)
}

#[derive(Clone)]
pub struct Calls {
    caller: station::Id,
    sources: Result<Sources, Refused>,
    packet: Arc<Packetd>,
    seat: Option<Seat>,
    hanging_up: TaskTracker,
}

impl Calls {
    pub(crate) fn new(
        caller: station::Id,
        sources: Result<Sources, Refused>,
        packet: Arc<Packetd>,
        seat: Option<Seat>,
    ) -> Self {
        Self { caller, sources, packet, seat, hanging_up: TaskTracker::new() }
    }

    pub(crate) async fn place(&self, to: Called) -> Result<Placed, Unplaced> {
        let sources = self.sources.as_ref().map_err(Clone::clone)?;
        self.packet.until_attached().await;
        let mut in_use = self.packet.status().await?.in_use();
        in_use.extend(station_called(&to));
        let src = sources.free(&in_use)?;
        log::info!("{} calls {to} as {src}", self.caller);
        let protocol = to.protocol();
        let called = match &to {
            Called::Ax25 { dst, .. } | Called::Netrom { dst } => Address::Station(*dst),
            Called::Rose { dst, .. } => Address::X121(*dst),
        };
        let endpoint = Endpoint { called: to, src };
        let Established { circuit, port, .. } = self.packet.connect(endpoint).await?;
        let listed = self.listed(&sessions::Placed { protocol, called, port }).await;
        Ok(Placed { circuit, listed, hanging_up: self.hanging_up.clone() })
    }

    pub(crate) async fn hung_up(&self) {
        self.hanging_up.close();
        self.hanging_up.wait().await;
    }

    async fn listed(&self, placed: &sessions::Placed) -> Option<(Seat, PlacedCall)> {
        let seat = self.seat.clone()?;
        match seat.call_placed(placed).await {
            Ok(call) => Some((seat, call)),
            Err(e) => {
                log::warn!("session {}: its call is not listed: {e}", seat.number());
                None
            }
        }
    }
}

pub(crate) struct Placed {
    pub(crate) circuit: Circuit,
    listed: Option<(Seat, PlacedCall)>,
    hanging_up: TaskTracker,
}

impl From<Circuit> for Placed {
    fn from(circuit: Circuit) -> Self {
        Self { circuit, listed: None, hanging_up: TaskTracker::new() }
    }
}

impl Placed {
    pub(crate) async fn leave(self, limit: Duration) {
        let Self { circuit, listed, hanging_up } = self;
        hanging_up.spawn(async move {
            if let Err(idle) = circuit.hang_up(Instant::now(), limit).await {
                log::info!("hung up on a called station that had not taken all we sent: {idle}");
            }
        });
        if let Some((seat, call)) = listed
            && let Err(e) = seat.call_ended(call).await
        {
            log::debug!("session {}: {e}", seat.number());
        }
    }
}

#[cfg(test)]
mod tests;
