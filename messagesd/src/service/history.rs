// SPDX-License-Identifier: ISC

use messages_api::v1;
use messagesd_client::wire;
use tonic::{Request, Response, Status};
use urf::packet::wire::Malformed;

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
