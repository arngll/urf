// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::sync::Arc;

use urf::circuit::Circuit;
use urf::packetd::{Protocol as Packetd, ProtocolError};
use urf::session::{Destinations, Established};
use urf::transport::{Address, Endpoint, Protocol};
use urf::types::station;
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
    #[error("{0} is the station's own callsign")]
    OwnCallsign(station::Id),
}

#[derive(Debug, thiserror::Error)]
pub enum Unplaced {
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error(transparent)]
    Failed(#[from] ProtocolError),
}

pub(crate) fn source(
    caller: station::Id,
    transmit: Transmit,
    own: &BTreeSet<station::Id>,
) -> Result<station::Id, Refused> {
    if transmit == Transmit::Unproved {
        return Err(Refused::NotProved(caller));
    }
    let src = caller.with_ssid(caller.ssid().flipped());
    if own.contains(&src) {
        return Err(Refused::OwnCallsign(src));
    }
    Ok(src)
}

pub(crate) fn own_callsigns(
    config: &urf::config::Config,
) -> Result<BTreeSet<station::Id>, urf::session::Error> {
    let destinations = Destinations::from_config(config)?;
    let mut own: BTreeSet<_> = destinations.ids().map(|(id, _)| *id).collect();
    own.insert(config.station.id);
    own.extend(config.node_ax25_callsign().copied());
    own.extend(config.netrom.as_ref().map(|netrom| netrom.id));
    Ok(own)
}

fn called_from(endpoint: Endpoint, src: station::Id) -> Endpoint {
    match endpoint {
        Endpoint::Ax25 { port, dst, via, .. } => Endpoint::Ax25 { port, dst, via, src },
        Endpoint::Netrom { dst, .. } => Endpoint::Netrom { dst, user: src },
        Endpoint::Rose { dst, called, .. } => Endpoint::Rose { dst, user: src, called },
    }
}

fn called(endpoint: &Endpoint) -> (Protocol, Address) {
    match endpoint {
        Endpoint::Ax25 { dst, .. } => (Protocol::Ax25, Address::Station(*dst)),
        Endpoint::Netrom { dst, .. } => (Protocol::Netrom, Address::Station(*dst)),
        Endpoint::Rose { dst, .. } => (Protocol::Rose, Address::X121(*dst)),
    }
}

#[derive(Clone)]
pub struct Calls {
    caller: station::Id,
    source: Result<station::Id, Refused>,
    packet: Arc<Packetd>,
    seat: Option<Seat>,
}

impl Calls {
    pub(crate) fn new(
        caller: station::Id,
        source: Result<station::Id, Refused>,
        packet: Arc<Packetd>,
        seat: Option<Seat>,
    ) -> Self {
        Self { caller, source, packet, seat }
    }

    pub(crate) async fn place(&self, to: Endpoint) -> Result<Placed, Unplaced> {
        let src = self.source.clone()?;
        let endpoint = called_from(to, src);
        log::info!("{} calls {endpoint} as {src}", self.caller);
        let (protocol, called) = called(&endpoint);
        let Established { circuit, port, .. } = self.packet.connect(endpoint).await?;
        let listed = self.listed(&sessions::Placed { protocol, called, port }).await;
        Ok(Placed { circuit, listed })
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
}

impl From<Circuit> for Placed {
    fn from(circuit: Circuit) -> Self {
        Self { circuit, listed: None }
    }
}

impl Placed {
    pub(crate) async fn ended(&mut self) {
        if let Some((seat, call)) = self.listed.take()
            && let Err(e) = seat.call_ended(call).await
        {
            log::debug!("session {}: {e}", seat.number());
        }
    }
}

#[cfg(test)]
mod tests;
