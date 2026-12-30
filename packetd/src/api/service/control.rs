// SPDX-License-Identifier: ISC

use packet_api::v1;
use packet_api::v1::ErrorReason;
use packet_api::v1::control_server::Control;
use tonic::{Request, Response, Status};
use urf::packet::status;
use urf::packet::wire::required;
use urf::station::wire::{Configure, RouteAdd};

use super::super::client_socket::NotServed;
use super::{Service, identity, stopping};
use crate::identity::{Applied, Identity};
use crate::stack;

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

impl Service {
    fn apply_identity(
        &self,
        expected_generation: Option<u64>,
        identity: Identity,
    ) -> Result<Applied, stack::Refused> {
        let outcome = self.0.stack.configure(expected_generation, identity)?;
        let mut live = self.live();
        self.close_endpoints_elsewhere(&mut live);
        if outcome.netrom_restarted {
            self.tell(live.advertised.everything(self.nodes_alias()));
            self.0.stack.router().iter().for_each(crate::router::Handle::announce);
        }
        Ok(outcome.applied)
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
        let service = self.clone();
        let applied = tokio::task::spawn_blocking(move || {
            service.apply_identity(expected_generation, identity)
        });
        let (Applied::Changed(generation) | Applied::Unchanged(generation)) =
            applied.await.map_err(|_| stopping())??;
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
        match RouteAdd::try_from(request.into_inner())? {
            RouteAdd::Rose(route) => self.0.stack.add_rose(self.rose_route(&route)?)?,
            RouteAdd::RoseNode(node) => self.0.stack.add_rose_node(node)?,
        }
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

    async fn quiesce(
        &self,
        _: Request<v1::QuiesceRequest>,
    ) -> Result<Response<v1::QuiesceReply>, Status> {
        let service = self.clone();
        let left = tokio::task::spawn_blocking(move || service.0.stack.quiesce());
        let left = left.await.map_err(|_| stopping())?;
        let links_left = u32::try_from(left).unwrap_or(u32::MAX);
        Ok(Response::new(v1::QuiesceReply { links_left }))
    }
}
