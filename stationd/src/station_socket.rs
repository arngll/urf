// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;

use jiff::Timestamp;
use station_api::v1;
use station_api::v1::lookup_server::LookupServer;
use station_api::v1::station_server::StationServer;
use tokio_util::sync::DropGuard;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use stationd_session::station_socket::{Directory, served};

#[derive(Clone)]
pub struct Station {
    started: Timestamp,
}

impl Station {
    pub fn started_at(started: Timestamp) -> Self {
        Self { started }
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
