// SPDX-License-Identifier: ISC

use packet_api::v1;
use packet_api::v1::control_client::ControlClient;
use packet_api::v1::station_client::StationClient;
use tonic::transport::Channel;
use tonic::{Response, Status};

use super::Error;
use super::protocols::{Line, Named};
use crate::wire::rose;
use crate::wire::station::{Configure, Neighbor, NeighborRemove, RouteRemove, Step};

#[derive(Debug, Clone)]
pub struct Control(Channel);

impl Control {
    pub const fn over(channel: Channel) -> Self {
        Self(channel)
    }

    fn line(&self) -> Line {
        Line::new(self.0.clone(), Named::nobody())
    }

    pub(super) async fn station<T, F, Fut>(&self, call: F) -> Result<T, Error>
    where
        F: FnOnce(StationClient<Line>) -> Fut,
        Fut: Future<Output = Result<Response<T>, Status>>,
    {
        Ok(call(StationClient::new(self.line())).await.map_err(super::gone)?.into_inner())
    }

    async fn control<T, F, Fut>(&self, call: F) -> Result<T, Error>
    where
        F: FnOnce(ControlClient<Line>) -> Fut,
        Fut: Future<Output = Result<Response<T>, Status>>,
    {
        Ok(call(ControlClient::new(self.line())).await.map_err(super::gone)?.into_inner())
    }

    pub async fn configure(&self, configure: Configure) -> Result<u64, Error> {
        let request = v1::ConfigureRequest::from(configure);
        let call =
            |mut control: ControlClient<Line>| async move { control.configure(request).await };
        Ok(self.control(call).await?.generation)
    }

    pub async fn neighbor_add(&self, neighbor: Neighbor) -> Result<(), Error> {
        let request = v1::NeighborAddRequest { neighbor: Some(neighbor.into()) };
        let call =
            |mut control: ControlClient<Line>| async move { control.neighbor_add(request).await };
        self.control(call).await.map(drop)
    }

    pub async fn neighbor_remove(&self, neighbor: NeighborRemove) -> Result<(), Error> {
        let request = v1::NeighborRemoveRequest::from(neighbor);
        let call = |mut control: ControlClient<Line>| async move {
            control.neighbor_remove(request).await
        };
        self.control(call).await.map(drop)
    }

    pub async fn route_add(&self, route: rose::Route) -> Result<(), Error> {
        let request = v1::RouteAddRequest { rose: Some(route.into()) };
        let call =
            |mut control: ControlClient<Line>| async move { control.route_add(request).await };
        self.control(call).await.map(drop)
    }

    pub async fn route_remove(&self, route: RouteRemove) -> Result<(), Error> {
        let request = v1::RouteRemoveRequest::from(route);
        let call =
            |mut control: ControlClient<Line>| async move { control.route_remove(request).await };
        self.control(call).await.map(drop)
    }

    pub async fn serve_clients(&self) -> Result<Step, Error> {
        let reply = self.control(|mut control| async move {
            control.serve_clients(v1::ServeClientsRequest {}).await
        });
        Ok(reply.await?.into())
    }

    pub async fn start_ports(&self) -> Result<Step, Error> {
        let reply = self.control(|mut control| async move {
            control.start_ports(v1::StartPortsRequest {}).await
        });
        Ok(reply.await?.into())
    }

    pub async fn quiesce(&self) -> Result<u32, Error> {
        let reply =
            self.control(|mut control| async move { control.quiesce(v1::QuiesceRequest {}).await });
        Ok(reply.await?.links_left)
    }
}
