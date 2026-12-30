// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use super::calls::Carries;
use crate::netrom::routing;
use crate::packet::calls::CircuitStatus;
use crate::packet::link::Port;
use crate::port;
use crate::station;
use crate::station::wire::{NeighborStatus, Objects, ProtocolObjects, Routes};
use crate::transport::{self, CircuitId};

pub(super) fn offered(ports: Vec<Port>) -> BTreeMap<port::Num, transport::Port> {
    ports
        .into_iter()
        .enumerate()
        .filter_map(|(at, Port { name, .. })| {
            let num = u16::try_from(at + 1).ok().and_then(port::Num::new)?;
            Some((num, transport::Port { name, num }))
        })
        .collect()
}

fn neighbor(status: &NeighborStatus) -> Option<routing::Neighbor> {
    Some(routing::Neighbor {
        station: status.neighbor.address,
        port: status.neighbor.port.clone(),
        quality: status.quality.and_then(routing::Quality::new)?,
        locked: status.configured,
    })
}

pub(super) fn tables(routes: &Routes, neighbors: &[NeighborStatus]) -> routing::Tables {
    routing::Tables {
        destinations: routes.destinations.clone(),
        neighbors: neighbors.iter().filter_map(neighbor).collect(),
    }
}

fn circuit<P: Carries>(status: &CircuitStatus<P>) -> transport::CircuitStatus {
    let info = P::info(&status.established);
    let port = info.port().cloned();
    transport::CircuitStatus {
        circuit: CircuitId(status.number),
        protocol: info.protocol,
        remote: info.remote,
        local: info.local,
        user: P::user(&status.established, status.inbound),
        port,
        opened: status.since,
        inbound: status.inbound,
    }
}

fn held<P: Carries>(objects: &ProtocolObjects<P>) -> impl Iterator<Item = station::Id> {
    let named = objects.endpoints.iter().filter_map(|endpoint| P::named(&endpoint.name));
    let dialed = objects.dialed.iter().flat_map(|call| P::dialed(&call.source, &call.dial));
    let rings = objects.ringing.iter().flat_map(|call| P::calling(&call.caller).stations());
    named.chain(dialed).chain(rings)
}

pub(super) fn status(objects: &Objects) -> transport::Status {
    let Objects { ax25, netrom, rose, arngll, .. } = objects;
    let endpoints =
        [ax25.endpoints.len(), netrom.endpoints.len(), rose.endpoints.len(), arngll.len()];
    transport::Status {
        listeners: endpoints.iter().sum(),
        circuits: ax25
            .circuits
            .iter()
            .map(circuit)
            .chain(netrom.circuits.iter().map(circuit))
            .chain(rose.circuits.iter().map(circuit))
            .collect(),
        held: held(ax25).chain(held(netrom)).chain(held(rose)).collect(),
    }
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
