// SPDX-License-Identifier: ISC

use packet_api::v1::ErrorReason;
use protocol::netrom::routing::Via;
use tonic::Status;
use urf::types::station;
use urf::wire::station::{Neighbor, NeighborRemove};
use urf::wire::{Malformed, status};

use super::Service;
use crate::{identity, port};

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
        let Neighbor { port, callsign, via, mode, netrom } = neighbor;
        let at = self.neighbor_at(callsign, &port, "neighbor.port")?;
        let offers = self.0.switch.mac(at.port).map(|mac| mac.described().offers);
        let offered = |mode| offers.as_ref().is_some_and(|offers| offers.offers(mode));
        if mode.is_some_and(|mode| !offered(mode)) {
            let malformed = Malformed::new("neighbor.mode", "the port does not offer it");
            return Err(status::field(ErrorReason::ModeNotOffered, malformed));
        }
        Ok(self.0.stack.add_neighbor(identity::Neighbor { at, via, mode, netrom })?)
    }

    pub(super) fn remove_neighbor(&self, named: &NeighborRemove) -> Result<(), Status> {
        let at = self.neighbor_at(named.callsign, &named.port, "port")?;
        Ok(self.0.stack.remove_neighbor(at)?)
    }
}
