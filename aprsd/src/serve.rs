// SPDX-License-Identifier: ISC

//! The gRPC service that ubbnode calls, implemented with the APRS task's
//! handle.

use aprs_api as pb;
use aprs_api::aprs_server::{Aprs, AprsServer};
use aprsd::types::MessageText;
use bstr::BString;
use tonic::{Request, Response, Status};

use crate::handle::Handle;

pub(crate) struct Service {
    handle: Handle,
}

impl Service {
    pub(crate) fn server(handle: Handle) -> AprsServer<Self> {
        AprsServer::new(Self { handle })
    }
}

fn gone(_: crate::handle::Gone) -> Status {
    Status::unavailable("the APRS task is gone")
}

#[tonic::async_trait]
impl Aprs for Service {
    async fn stations(
        &self,
        _: Request<pb::StationsRequest>,
    ) -> Result<Response<pb::StationsReply>, Status> {
        let stations = self.handle.stations().await.map_err(gone)?;
        Ok(Response::new(pb::StationsReply {
            stations: stations.iter().map(pb::StationRecord::from).collect(),
        }))
    }

    async fn station(
        &self,
        request: Request<pb::StationRequest>,
    ) -> Result<Response<pb::StationReply>, Status> {
        let station = self.handle.station(&request.into_inner().call).await.map_err(gone)?;
        Ok(Response::new(pb::StationReply {
            station: station.as_ref().map(pb::StationRecord::from),
        }))
    }

    async fn messages_pending(
        &self,
        _: Request<pb::MessagesPendingRequest>,
    ) -> Result<Response<pb::MessagesPendingReply>, Status> {
        let pending = self.handle.messages_pending().await.map_err(gone)?;
        Ok(Response::new(pb::MessagesPendingReply { pending: pending as u64 }))
    }

    async fn send_message(
        &self,
        request: Request<pb::SendMessageRequest>,
    ) -> Result<Response<pb::SendMessageReply>, Status> {
        let pb::SendMessageRequest { addressee, text } = request.into_inner();
        let text = MessageText::try_from(BString::from(text))
            .map_err(|refused| Status::invalid_argument(refused.to_string()))?;
        let number = self
            .handle
            .send_message(addressee, text)
            .await
            .map_err(gone)?
            .map_err(|refused| Status::failed_precondition(refused.to_string()))?;
        Ok(Response::new(pb::SendMessageReply { number }))
    }

    async fn kill_object(
        &self,
        request: Request<pb::KillObjectRequest>,
    ) -> Result<Response<pb::KillObjectReply>, Status> {
        let Ok(name) = String::from_utf8(request.into_inner().name) else {
            return Ok(Response::new(pb::KillObjectReply { killed: false }));
        };
        let killed = self.handle.kill_object(name).await.map_err(gone)?;
        Ok(Response::new(pb::KillObjectReply { killed }))
    }
}
