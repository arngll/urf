// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;
use std::sync::{Arc, OnceLock};

use jiff::Timestamp;
use station_api::v1;
use station_api::v1::lookup_server::LookupServer;
use station_api::v1::station_server::StationServer;
use tokio_util::sync::DropGuard;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use stationd_session::station_socket::{Directory, served};
use urf::packetd::Protocol;

#[derive(Clone)]
pub struct Station {
    started: Timestamp,
    packetd: Arc<OnceLock<Arc<Protocol>>>,
}

impl Station {
    pub fn started_at(started: Timestamp) -> Self {
        Self { started, packetd: Arc::default() }
    }

    pub fn reaches_packetd_by(&self, packetd: &Arc<Protocol>) {
        self.packetd.get_or_init(|| packetd.clone());
    }
}

#[tonic::async_trait]
impl v1::station_server::Station for Station {
    async fn started(
        &self,
        _: Request<v1::StartedRequest>,
    ) -> Result<Response<v1::StartedReply>, Status> {
        Ok(Response::new(urf::stationd::started::reply(self.started)))
    }

    async fn packetd_client(
        &self,
        _: Request<v1::PacketdClientRequest>,
    ) -> Result<Response<v1::PacketdClientReply>, Status> {
        let client = self.packetd.get().and_then(|packetd| packetd.client());
        Ok(Response::new(urf::stationd::packetd_client::reply(client)))
    }
}

pub fn service(
    directory: &Directory,
    station: Station,
) -> std::io::Result<(UnixStream, DropGuard)> {
    served(
        Server::builder()
            .add_service(LookupServer::new(directory.clone()))
            .add_service(StationServer::new(station)),
    )
}

#[cfg(test)]
mod tests;
