// SPDX-License-Identifier: ISC

use tonic::{Request, Response, Status};
use urf::packet::wire::moment;
use urf::service::well_formed;
use user_api::v1;
use userd_client::wire;

use super::{asked, callsign};
use crate::store::wp::Handle;

pub(super) struct WhitePages {
    pub(super) store: Handle,
}

#[tonic::async_trait]
impl v1::white_pages_server::WhitePages for WhitePages {
    async fn look_up(
        &self,
        request: Request<v1::LookUpRequest>,
    ) -> Result<Response<v1::LookUpReply>, Status> {
        let call = callsign(&request.into_inner().callsign)?;
        let record = asked(&self.store, move |store| store.lookup(&call)).await?;
        Ok(Response::new(v1::LookUpReply { record: record.as_ref().map(wire::record) }))
    }

    async fn update(
        &self,
        request: Request<v1::UpdateRequest>,
    ) -> Result<Response<v1::UpdateReply>, Status> {
        let request = request.into_inner();
        let call = callsign(&request.callsign)?;
        let authority = well_formed(wire::read_authority(request.authority()))?;
        let at = well_formed(moment("at", request.at))?;
        let info = well_formed(wire::read_update(request))?;
        let accepted =
            asked(&self.store, move |store| store.update(&call, authority, &info, at)).await?;
        Ok(Response::new(v1::UpdateReply { accepted }))
    }

    async fn list(
        &self,
        _: Request<v1::ListRecordsRequest>,
    ) -> Result<Response<v1::ListRecordsReply>, Status> {
        let records = asked(&self.store, Handle::all_records).await?;
        let records = records.iter().map(wire::record).collect();
        Ok(Response::new(v1::ListRecordsReply { records }))
    }

    async fn count(
        &self,
        _: Request<v1::CountRecordsRequest>,
    ) -> Result<Response<v1::CountRecordsReply>, Status> {
        let count = asked(&self.store, Handle::record_count).await?;
        Ok(Response::new(v1::CountRecordsReply { count: wire::count(count) }))
    }

    async fn promote(
        &self,
        request: Request<v1::PromoteRequest>,
    ) -> Result<Response<v1::PromoteReply>, Status> {
        let now = well_formed(moment("now", request.into_inner().now))?;
        asked(&self.store, move |store| store.housekeeping(now)).await?;
        Ok(Response::new(v1::PromoteReply {}))
    }

    async fn clear_changed(
        &self,
        request: Request<v1::ClearChangedRequest>,
    ) -> Result<Response<v1::ClearChangedReply>, Status> {
        let said = request.into_inner().said.into_iter().map(wire::read_record);
        let said: Vec<_> = well_formed(said.collect())?;
        asked(&self.store, move |store| store.clear_changed(&said)).await?;
        Ok(Response::new(v1::ClearChangedReply {}))
    }
}
