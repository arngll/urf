// SPDX-License-Identifier: ISC

use std::sync::Arc;

use packet_api::v1;
use packet_api::v1::ErrorReason;
use packet_api::v1::control_server::Control;
use tonic::{Request, Response, Status};
use urf::wire::station::Configure;
use urf::wire::{required, rose, status};

use super::super::client_socket::NotServed;
use super::{Service, identity, stopping};
use crate::identity::Applied;

impl From<NotServed> for Status {
    fn from(why: NotServed) -> Self {
        match why {
            NotServed::NotConfigured => {
                status::refused(ErrorReason::NotConfigured, why.to_string())
            }
            NotServed::NotBound { .. } => Status::failed_precondition(why.to_string()),
        }
    }
}

#[tonic::async_trait]
impl Control for Service {
    async fn configure(
        &self,
        request: Request<v1::ConfigureRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        let Configure { identity, expected_generation } = request.into_inner().try_into()?;
        let identity = identity::stated(identity, |name, field| self.port_named(name, field))?;
        let stack = Arc::clone(&self.0.stack);
        let outcome =
            tokio::task::spawn_blocking(move || stack.configure(expected_generation, identity))
                .await
                .map_err(|_| stopping())??;
        if outcome.netrom_restarted {
            let live = self.live();
            self.tell(live.advertised.everything(self.nodes_alias()));
        }
        let (Applied::Changed(generation) | Applied::Unchanged(generation)) = outcome.applied;
        Ok(Response::new(v1::ConfigureReply { generation }))
    }

    async fn neighbor_add(
        &self,
        request: Request<v1::NeighborAddRequest>,
    ) -> Result<Response<v1::NeighborAddReply>, Status> {
        self.add_neighbor(required(request.into_inner().neighbor, "neighbor")?)?;
        Ok(Response::new(v1::NeighborAddReply {}))
    }

    async fn neighbor_remove(
        &self,
        request: Request<v1::NeighborRemoveRequest>,
    ) -> Result<Response<v1::NeighborRemoveReply>, Status> {
        self.remove_neighbor(&request.into_inner().try_into()?)?;
        Ok(Response::new(v1::NeighborRemoveReply {}))
    }

    async fn route_add(
        &self,
        request: Request<v1::RouteAddRequest>,
    ) -> Result<Response<v1::RouteAddReply>, Status> {
        let route: rose::Route = required(request.into_inner().rose, "rose")?;
        self.0.stack.add_rose(self.rose_route(&route)?)?;
        Ok(Response::new(v1::RouteAddReply {}))
    }

    async fn route_remove(
        &self,
        request: Request<v1::RouteRemoveRequest>,
    ) -> Result<Response<v1::RouteRemoveReply>, Status> {
        self.remove_route(request.into_inner().try_into()?).await?;
        Ok(Response::new(v1::RouteRemoveReply {}))
    }

    async fn serve_clients(
        &self,
        _: Request<v1::ServeClientsRequest>,
    ) -> Result<Response<v1::ServeClientsReply>, Status> {
        let step = self.0.client_socket.serve(self).await?;
        Ok(Response::new(step.into()))
    }

    async fn start_ports(
        &self,
        _: Request<v1::StartPortsRequest>,
    ) -> Result<Response<v1::StartPortsReply>, Status> {
        Ok(Response::new(self.0.stack.start_ports().into()))
    }
}
