// SPDX-License-Identifier: ISC

use messages_api::v1;
use messagesd_client::forward::Handle;
use tonic::{Request, Response, Status};

use super::forward::refused;
use super::gate::Gate;

pub(super) struct Control {
    pub(super) forward: Handle,
    pub(super) gate: Gate,
}

#[tonic::async_trait]
impl v1::control_server::Control for Control {
    async fn stop_forwarding(
        &self,
        _: Request<v1::StopForwardingRequest>,
    ) -> Result<Response<v1::StopForwardingReply>, Status> {
        self.forward.stop_forwarding().await.map_err(refused)?;
        log::info!("no partner is named to be called from here on");
        Ok(Response::new(v1::StopForwardingReply {}))
    }

    async fn quiesce(
        &self,
        _: Request<v1::QuiesceRequest>,
    ) -> Result<Response<v1::QuiesceReply>, Status> {
        self.gate.close().await;
        log::info!("the stores are at rest, and no more requests are taken");
        Ok(Response::new(v1::QuiesceReply {}))
    }
}
