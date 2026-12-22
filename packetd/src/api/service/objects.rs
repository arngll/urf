// SPDX-License-Identifier: ISC

use tonic::Status;
use urf::wire::arngll::{self, Arngll};
use urf::wire::ax25;
use urf::wire::calls::{Circuit, CircuitStatus, Endpoint, EndpointStatus};
use urf::wire::rose::SwitchedCall;
use urf::wire::station::{Objects, ProtocolObjects};

use super::super::clients::Contact;
use super::super::descriptor::Descriptor;
use super::super::{Number, Refused};
use super::{Binds, Rung, Service, stopping};
use crate::rose::NoRose;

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

    pub(super) async fn held(&self, client: Number) -> Result<Objects, Status> {
        let discarded = self.0.switch.discarded().total();
        Ok(Objects {
            ax25: self.held_by(client).await,
            netrom: self.held_by(client).await,
            rose: self.held_by(client).await,
            arngll: self.arngll_endpoints(client),
            text_on_layer3_links: ax25::Discarded {
                count: discarded.count,
                bytes: discarded.bytes,
            },
            switched: self.switched().await?,
        })
    }

    async fn held_by<P: Rung>(&self, client: Number) -> ProtocolObjects<P>
    where
        Endpoint<P>: Descriptor,
    {
        let calls = P::calls(&self.0);
        let (rung_on, ringing): (Vec<Number>, Vec<_>) =
            calls.all_ringing(client).into_iter().unzip();
        ProtocolObjects {
            endpoints: self.endpoints(client, &rung_on),
            dialed: calls.all_dialed(client),
            ringing,
            circuits: calls.all_circuits(client).await,
        }
    }

    fn endpoints<P: Rung>(&self, client: Number, rung_on: &[Number]) -> Vec<EndpointStatus<P>>
    where
        Endpoint<P>: Descriptor,
    {
        let mut live = self.live();
        let described = P::endpoints(&mut live).all().map(|(names, open)| {
            let ringing = rung_on.iter().filter(|endpoint| **endpoint == names.number).count();
            EndpointStatus {
                number: names.number.0,
                endpoint: (names.owner == client).then(|| open.bound.endpoint.clone()),
                name: open.name.clone(),
                backlog: open.bound.backlog,
                answer_time: open.bound.answer_time,
                ringing: u32::try_from(ringing).unwrap_or(u32::MAX),
            }
        });
        described.collect()
    }

    fn arngll_endpoints(&self, client: Number) -> Vec<arngll::EndpointStatus> {
        let mut live = self.live();
        let described =
            Arngll::endpoints(&mut live).all().map(|(names, open)| arngll::EndpointStatus {
                number: names.number.0,
                endpoint: (names.owner == client).then(|| open.bound.endpoint.clone()),
                name: open.name.clone(),
            });
        described.collect()
    }
}
