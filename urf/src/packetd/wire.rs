// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use super::calls::Carries;
use crate::transport::{self, CircuitId};
use crate::types::netrom::routing;
use crate::types::port;
use crate::wire::calls::CircuitStatus;
use crate::wire::link::Port;
use crate::wire::station::{NeighborStatus, Objects, Routes};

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

fn neighbor(status: NeighborStatus) -> Option<routing::Neighbor> {
    Some(routing::Neighbor {
        station: status.neighbor.callsign,
        port: status.neighbor.port,
        quality: status.quality.and_then(routing::Quality::new)?,
        locked: status.configured,
    })
}

pub(super) fn tables(routes: Routes, neighbors: Vec<NeighborStatus>) -> routing::Tables {
    routing::Tables {
        destinations: routes.destinations,
        neighbors: neighbors.into_iter().filter_map(neighbor).collect(),
    }
}

fn circuit<P: Carries>(status: &CircuitStatus<P>) -> transport::CircuitStatus {
    let info = P::info(&status.established, CircuitId(status.number));
    transport::CircuitStatus {
        circuit: info.circuit,
        protocol: info.protocol,
        remote: info.remote,
        local: info.local,
        user: info.user,
        port: info.port,
        opened: status.since,
        inbound: status.inbound,
    }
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
    }
}
