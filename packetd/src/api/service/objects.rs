// SPDX-License-Identifier: ISC

use std::time::Instant;

use tonic::Status;
use urf::arngll::wire::Arngll;
use urf::packet::calls::{Ax25, Circuit, CircuitStatus, Endpoint, EndpointStatus};
use urf::rose::wire::SwitchedCall;
use urf::station::wire::{Objects, ProtocolObjects};
use urf::{arngll, ax25};

use super::super::clients::Contact;
use super::super::descriptor::Descriptor;
use super::super::rings::{self, Rings};
use super::super::{Number, Refused};
use super::{Binds, Rung, Service, stopping};
use crate::flexnet::NoFlexnet;
use crate::neighbor::NeighborLink;
use crate::rose::NoRose;
use crate::router::NoRouter;
use crate::switch::LinkKey;

impl Service {
    pub(super) async fn status<P: Rung>(
        &self,
        contact: &Contact,
        circuit: Circuit<P>,
    ) -> Result<CircuitStatus<P>, Refused> {
        let number = contact.ours(&circuit)?;
        let status = P::calls(&self.0).circuit(number)?.status().await?;
        Ok(CircuitStatus { circuit: Some(circuit), ..status })
    }

    async fn switched(&self) -> Result<Vec<SwitchedCall>, Status> {
        let Some(rose) = self.0.stack.rose() else {
            return Ok(Vec::new());
        };
        let switched = rose.switched().await.map_err(|NoRose| stopping())?;
        let named = switched.iter().filter_map(|call| call.named(|port| self.port_name(port)));
        Ok(named.collect())
    }

    async fn neighbor_links(&self) -> Result<Vec<ax25::wire::NeighborLink>, Status> {
        let mut links = match self.0.stack.router() {
            Some(router) => router.links().await.map_err(|NoRouter| stopping())?,
            None => Vec::new(),
        };
        if let Some(rose) = self.0.stack.rose() {
            links.extend(rose.links().await.map_err(|NoRose| stopping())?);
        }
        if let Some(flexnet) = self.0.stack.flexnet() {
            links.extend(flexnet.links().await.map_err(|NoFlexnet| stopping())?);
        }
        Ok(links.iter().filter_map(|link| self.neighbor_link(link)).collect())
    }

    fn neighbor_link(&self, link: &NeighborLink) -> Option<ax25::wire::NeighborLink> {
        let LinkKey { port, remote, local } = link.key;
        Some(ax25::wire::NeighborLink {
            neighbor: remote,
            port: self.port_name(port)?,
            local,
            via: self.0.switch.mac(port)?.path_to(remote),
            effective: link.effective.map(|up| rings::effective(&up, link.pid, &[])),
            round_trip: link.sending.round_trip,
            sequence: link.sending.sequence,
            call: link.call.and_then(|call| Ax25::call_status(call, Instant::now())),
        })
    }

    pub(super) async fn held(&self, client: Option<Number>) -> Result<Objects, Status> {
        let discarded = self.0.switch.discarded().total();
        Ok(Objects {
            ax25: self.held_by(client).await,
            netrom: self.held_by(client).await,
            rose: self.held_by(client).await,
            arngll: self.arngll_endpoints(client),
            text_on_layer3_links: ax25::wire::Discarded {
                count: discarded.count,
                bytes: discarded.bytes,
            },
            switched: self.switched().await?,
            neighbor_links: self.neighbor_links().await?,
        })
    }

    async fn held_by<P: Rung>(&self, client: Option<Number>) -> ProtocolObjects<P>
    where
        Endpoint<P>: Descriptor,
    {
        let calls = P::calls(&self.0);
        let (rung_on, ringing): (Vec<Option<Number>>, Vec<_>) =
            calls.all_ringing(client).into_iter().unzip();
        ProtocolObjects {
            endpoints: self.endpoints(client, &rung_on),
            dialed: calls.all_dialed(client),
            ringing,
            circuits: calls.all_circuits(client).await,
        }
    }

    fn endpoints<P: Rung>(
        &self,
        client: Option<Number>,
        rung_on: &[Option<Number>],
    ) -> Vec<EndpointStatus<P>>
    where
        Endpoint<P>: Descriptor,
    {
        let mut live = self.live();
        let described = P::endpoints(&mut live).all().map(|(names, open)| {
            let ringing =
                rung_on.iter().filter(|endpoint| **endpoint == Some(names.number)).count();
            EndpointStatus {
                number: names.number.0,
                endpoint: (Some(names.owner) == client).then(|| open.bound.endpoint.clone()),
                name: open.name.clone(),
                backlog: open.bound.backlog,
                answer_time: open.bound.answer_time,
                ringing: u32::try_from(ringing).unwrap_or(u32::MAX),
            }
        });
        described.collect()
    }

    fn arngll_endpoints(&self, client: Option<Number>) -> Vec<arngll::wire::EndpointStatus> {
        let mut live = self.live();
        let described =
            Arngll::endpoints(&mut live).all().map(|(names, open)| arngll::wire::EndpointStatus {
                number: names.number.0,
                endpoint: (Some(names.owner) == client).then(|| open.bound.endpoint.clone()),
                name: open.name.clone(),
            });
        described.collect()
    }
}
