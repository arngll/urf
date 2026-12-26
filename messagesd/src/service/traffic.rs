// SPDX-License-Identifier: ISC

use messages_api::v1;
use messagesd_client::wire;
use tonic::{Request, Response, Status};
use urf::time::Clock;

use super::{asked, well_formed};
use crate::store::message::Handle;

pub(super) struct Traffic {
    pub(super) store: Handle,
    pub(super) clock: Clock,
}

#[tonic::async_trait]
impl v1::traffic_server::Traffic for Traffic {
    async fn record_act(
        &self,
        request: Request<v1::RecordActRequest>,
    ) -> Result<Response<v1::RecordActReply>, Status> {
        let v1::RecordActRequest { message, act, requester } = request.into_inner();
        let which = well_formed(wire::read_reference(message))?;
        let act = well_formed(wire::traffic::read_act(act))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let now = self.clock.now();
        asked(&self.store, move |store| store.record(&which, act, requester, now)).await?;
        Ok(Response::new(v1::RecordActReply {}))
    }

    async fn list_waiting(
        &self,
        _: Request<v1::ListWaitingRequest>,
    ) -> Result<Response<v1::ListWaitingReply>, Status> {
        let waiting = asked(&self.store, Handle::waiting).await?;
        let radiograms = waiting.iter().map(wire::traffic::radiogram).collect();
        Ok(Response::new(v1::ListWaitingReply { radiograms }))
    }

    async fn list_steps(
        &self,
        request: Request<v1::ListStepsRequest>,
    ) -> Result<Response<v1::ListStepsReply>, Status> {
        let v1::ListStepsRequest { message, requester } = request.into_inner();
        let which = well_formed(wire::read_reference(message))?;
        let requester = well_formed(wire::read_requester(requester))?;
        let steps = asked(&self.store, move |store| store.steps(&which, requester)).await?;
        let steps = steps.iter().map(wire::traffic::step).collect();
        Ok(Response::new(v1::ListStepsReply { steps }))
    }

    async fn make_report(
        &self,
        request: Request<v1::MakeReportRequest>,
    ) -> Result<Response<v1::MakeReportReply>, Status> {
        let period = well_formed(wire::traffic::read_period(request.into_inner().period))?;
        let report = asked(&self.store, move |store| store.report(period)).await?;
        Ok(Response::new(wire::traffic::report(&report)))
    }
}
