// SPDX-License-Identifier: ISC

use std::path::Path;

use station_api::v1;
use station_api::v1::heard_server::HeardServer;
use station_api::v1::station_server::StationServer;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use crate::mheard;
use urf::stationd::station::Stats;

struct Station {
    stats: Stats,
}

#[tonic::async_trait]
impl v1::station_server::Station for Station {
    async fn stats(
        &self,
        _: Request<v1::StatsRequest>,
    ) -> Result<Response<v1::StatsReply>, Status> {
        Ok(Response::new(self.stats.into()))
    }
}

pub(crate) fn serve(path: &Path, mheard: mheard::Handle, stats: Stats) -> std::io::Result<()> {
    let router = Server::builder()
        .add_service(HeardServer::new(mheard))
        .add_service(StationServer::new(Station { stats }));
    stationd::sockets::serve(path, router)
}

#[cfg(test)]
mod tests;
