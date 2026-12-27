// SPDX-License-Identifier: ISC

use std::sync::{Arc, Mutex, PoisonError};

use jiff::Timestamp;
use station_api::v1;
use station_api::v1::station_server::{Station, StationServer};
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use super::station_socket;
use crate::station::wire::Client;
use crate::stationd::{Socket, packetd_client, started};

#[derive(Clone, Default)]
enum PacketdClient {
    #[default]
    Unregistered,
    Registered(Client),
    Unanswered,
}

#[derive(Clone, Default)]
pub struct Stationd(Arc<Mutex<PacketdClient>>);

impl Stationd {
    pub fn registered_as(client: Client) -> Self {
        Self::with(PacketdClient::Registered(client))
    }

    pub fn that_does_not_answer() -> Self {
        Self::with(PacketdClient::Unanswered)
    }

    fn with(client: PacketdClient) -> Self {
        Self(Arc::new(Mutex::new(client)))
    }

    pub fn registers_as(&self, client: Client) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = PacketdClient::Registered(client);
    }

    pub async fn socket(&self) -> Socket {
        station_socket(Server::builder().add_service(StationServer::new(self.clone()))).await
    }
}

#[tonic::async_trait]
impl Station for Stationd {
    async fn started(
        &self,
        _: Request<v1::StartedRequest>,
    ) -> Result<Response<v1::StartedReply>, Status> {
        Ok(Response::new(started::reply(Timestamp::UNIX_EPOCH)))
    }

    async fn packetd_client(
        &self,
        _: Request<v1::PacketdClientRequest>,
    ) -> Result<Response<v1::PacketdClientReply>, Status> {
        let client = self.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let client = match client {
            PacketdClient::Unregistered => None,
            PacketdClient::Registered(client) => Some(client),
            PacketdClient::Unanswered => std::future::pending().await,
        };
        Ok(Response::new(packetd_client::reply(client)))
    }
}
