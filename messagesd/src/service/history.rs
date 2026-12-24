// SPDX-License-Identifier: ISC

use messages_api::v1;
use messagesd_client::wire;
use tonic::{Request, Response, Status};
use urf::wire::{Malformed, length, moment};

use super::{asked, well_formed};
use crate::store::hadr::Handle;

pub(super) struct History {
    pub(super) store: Handle,
}

fn read_hops(hops: u32) -> Result<u8, Malformed> {
    u8::try_from(hops).map_err(|_| Malformed::new("hops", format!("{hops} is more than 255")))
}

#[tonic::async_trait]
impl v1::history_server::History for History {
    async fn record(
        &self,
        request: Request<v1::RecordRequest>,
    ) -> Result<Response<v1::RecordReply>, Status> {
        let v1::RecordRequest { dst, partner, now, outcome } = request.into_inner();
        let partner = well_formed(wire::read_partner("partner", &partner))?;
        let now = well_formed(moment("now", now))?;
        let outcome = well_formed(wire::read_outcome(outcome))?;
        asked(&self.store, move |store| store.record_fwd(&dst, &partner, outcome, now)).await?;
        Ok(Response::new(v1::RecordReply {}))
    }

    async fn set_hops(
        &self,
        request: Request<v1::SetHopsRequest>,
    ) -> Result<Response<v1::SetHopsReply>, Status> {
        let v1::SetHopsRequest { dst, partner, hops } = request.into_inner();
        let partner = well_formed(wire::read_partner("partner", &partner))?;
        let hops = well_formed(read_hops(hops))?;
        asked(&self.store, move |store| store.update_hops(&dst, &partner, hops)).await?;
        Ok(Response::new(v1::SetHopsReply {}))
    }

    async fn select_partner(
        &self,
        request: Request<v1::SelectPartnerRequest>,
    ) -> Result<Response<v1::SelectPartnerReply>, Status> {
        let v1::SelectPartnerRequest { dst, now, reselect } = request.into_inner();
        let now = well_formed(moment("now", now))?;
        let reselect = well_formed(length("reselect", reselect))?;
        let partner =
            asked(&self.store, move |store| store.select_partner(&dst, now, reselect)).await?;
        Ok(Response::new(v1::SelectPartnerReply {
            partner: partner.map(|partner| partner.to_string()),
        }))
    }

    async fn discard_stale(
        &self,
        request: Request<v1::DiscardStaleRequest>,
    ) -> Result<Response<v1::DiscardStaleReply>, Status> {
        let v1::DiscardStaleRequest { now, age } = request.into_inner();
        let now = well_formed(moment("now", now))?;
        let age = well_formed(wire::read_age("age", age))?;
        asked(&self.store, move |store| store.discard_stale(now, age)).await?;
        Ok(Response::new(v1::DiscardStaleReply {}))
    }

    async fn list(
        &self,
        _: Request<v1::HistoryListRequest>,
    ) -> Result<Response<v1::HistoryListReply>, Status> {
        let destinations = asked(&self.store, Handle::destinations).await?;
        Ok(Response::new(v1::HistoryListReply {
            destinations: destinations.iter().map(wire::history).collect(),
        }))
    }
}
