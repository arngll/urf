// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::time::Instant;

use packet_api::v1::ErrorReason;
use protocol::ax25;
use protocol::netrom::routing::Via;
use tonic::Status;
use urf::ax25::wire::{Opening, Path};
use urf::packet::status as refusal;
use urf::packet::wire::Malformed;
use urf::rose;
use urf::station;
use urf::station::wire::{Neighbor, NeighborOptions, NeighborRemove, NeighborStatus};

use super::{Service, no_such_port, stopping};
use crate::heard::Observed;
use crate::rose::{NeighborStates, NoRose};
use crate::{identity, port, router};

fn neighbor(
    port: &port::Name,
    at: Via<port::Num>,
    configured: Option<&identity::Neighbor>,
) -> Neighbor {
    let learned = Neighbor {
        port: port.clone(),
        address: at.id,
        via: Path::DIRECT,
        mode: None,
        netrom: None,
        max_calls: None,
        options: NeighborOptions::default(),
    };
    let Some(configured) = configured else {
        return learned;
    };
    let identity::Neighbor { at: _, via, mode, netrom, max_calls, options } = configured;
    Neighbor {
        via: via.clone(),
        mode: *mode,
        netrom: *netrom,
        max_calls: *max_calls,
        options: options.clone(),
        ..learned
    }
}

fn status(
    port: &port::Name,
    at: Via<port::Num>,
    configured: Option<&identity::Neighbor>,
    observed: &Observed,
    quality: Option<u8>,
    rose: Option<rose::wire::NeighborState>,
    opening: Option<Opening>,
) -> NeighborStatus {
    NeighborStatus {
        neighbor: neighbor(port, at, configured),
        configured: configured.is_some(),
        heard_in: observed.heard_in,
        last_heard: observed.last_heard,
        frames_sent: observed.sent.frames,
        frames_received: observed.received.frames,
        bytes_sent: observed.sent.bytes,
        bytes_received: observed.received.bytes,
        conditions: observed.conditions,
        quality,
        rose,
        opening,
    }
}

fn as_listed(remembered: ax25::Opening) -> Opening {
    match remembered {
        ax25::Opening::V20 => Opening::V20,
        ax25::Opening::V20Plus => Opening::V20Plus,
        ax25::Opening::V22Minus => Opening::V22Minus,
        ax25::Opening::V22 => Opening::V22,
    }
}

impl Service {
    fn neighbor_at(
        &self,
        id: station::Id,
        on: &port::Name,
        field: &str,
    ) -> Result<Via<port::Num>, Status> {
        Ok(Via { id, port: self.port_named(on, field)? })
    }

    pub(super) fn add_neighbor(&self, neighbor: Neighbor) -> Result<(), Status> {
        let Neighbor { port, address, via, mode, netrom, max_calls, options } = neighbor;
        let at = self.neighbor_at(address, &port, "neighbor.port")?;
        let mac = self.0.switch.mac(at.port).ok_or_else(|| no_such_port("neighbor.port", &port))?;
        let offers = mac.described().offers;
        let offered = |mode| offers.offers(mode);
        if mode.is_some_and(|mode| !offered(mode)) {
            let malformed = Malformed::new("neighbor.mode", "the port does not offer it");
            return Err(refusal::field(ErrorReason::ModeNotOffered, &malformed));
        }
        let neighbor = identity::Neighbor { at, via, mode, netrom, max_calls, options };
        Ok(self.0.stack.add_neighbor(neighbor)?)
    }

    async fn qualities(&self) -> Result<BTreeMap<Via<port::Num>, u8>, Status> {
        let Some(router) = self.0.stack.router() else {
            return Ok(BTreeMap::new());
        };
        let known = router.routes().await.map_err(|router::NoRouter| stopping())?.neighbors;
        let at = |known: &router::Neighbor| Via { id: known.station, port: known.port };
        Ok(known.iter().map(|known| (at(known), known.quality.get())).collect())
    }

    async fn rose_states(&self) -> Result<NeighborStates, Status> {
        let Some(rose) = self.0.stack.rose() else {
            return Ok(BTreeMap::new());
        };
        rose.neighbors().await.map_err(|NoRose| stopping())
    }

    fn neighbors_seen_on(
        &self,
        port: &port::Description,
        qualities: &BTreeMap<Via<port::Num>, u8>,
        rose_states: &NeighborStates,
        now: Instant,
    ) -> Option<Vec<NeighborStatus>> {
        let routes = self.0.stack.routes();
        let mut known = self.0.switch.mac(port.id)?.observed(now);
        let configured = routes.neighbors().filter(|neighbor| neighbor.at.port == port.id);
        for neighbor in configured {
            known.entry(neighbor.at.id).or_default();
        }
        let status = |(id, observed)| {
            let at = Via { id, port: port.id };
            let quality = qualities.get(&at).copied();
            let rose = rose_states.get(&at).map(|state| state.at(now));
            let opening = self.0.switch.remembered(port.id, id, now).map(as_listed);
            status(&port.name, at, routes.neighbor(at), &observed, quality, rose, opening)
        };
        Some(known.into_iter().map(status).collect())
    }

    pub(super) async fn neighbors(&self) -> Result<Vec<NeighborStatus>, Status> {
        let qualities = self.qualities().await?;
        let rose_states = self.rose_states().await?;
        let now = Instant::now();
        let ports = self.0.switch.port_list();
        let on_port = |port| self.neighbors_seen_on(port, &qualities, &rose_states, now);
        Ok(ports.iter().filter_map(on_port).flatten().collect())
    }

    pub(super) fn remove_neighbor(&self, named: &NeighborRemove) -> Result<(), Status> {
        let at = self.neighbor_at(named.address, &named.port, "port")?;
        Ok(self.0.stack.remove_neighbor(at)?)
    }
}
