// SPDX-License-Identifier: ISC

use station_api::v1;
use station_api::v1::station_server::{Station, StationServer};
use tonic::{Request, Response, Status};

use crate::stationd::station::Stats;

pub struct Stationd {
    stats: Stats,
}

#[tonic::async_trait]
impl Station for Stationd {
    async fn stats(
        &self,
        _: Request<v1::StatsRequest>,
    ) -> Result<Response<v1::StatsReply>, Status> {
        Ok(Response::new(self.stats.into()))
    }
}

pub fn serving(stats: Stats) -> StationServer<Stationd> {
    StationServer::new(Stationd { stats })
}
