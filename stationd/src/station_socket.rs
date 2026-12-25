// SPDX-License-Identifier: ISC

use std::os::unix::net::UnixStream;

use jiff::Timestamp;
use station_api::v1;
use station_api::v1::lookup_server::LookupServer;
use station_api::v1::station_server::StationServer;
use tokio_util::sync::{CancellationToken, DropGuard};
use tonic::transport::Server;
use tonic::transport::server::Router;
use tonic::{Request, Response, Status};

use stationd_session::station_socket::{Directory, serve};

#[derive(Debug, Clone, Copy)]
pub struct Station {
    pub started: Timestamp,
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

pub fn lookup(directory: &Directory) -> std::io::Result<(UnixStream, DropGuard)> {
    served(Server::builder().add_service(LookupServer::new(directory.clone())))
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

fn served(router: Router) -> std::io::Result<(UnixStream, DropGuard)> {
    let (ours, theirs) = UnixStream::pair()?;
    let ended = CancellationToken::new();
    serve(router, ours, ended.clone())?;
    Ok((theirs, ended.drop_guard()))
}

#[cfg(test)]
mod tests;
