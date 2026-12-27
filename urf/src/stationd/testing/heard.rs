// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use station_api::v1;
use station_api::v1::heard_server::{Heard, HeardServer};
use tonic::transport::Server;
use tonic::transport::server::Router;
use tonic::{Request, Response, Status};

use super::serving::on_this_runtime;
use crate::port;
use crate::station::testing::id;
use crate::stationd::heard::{Entry, List, Mode};

struct Stationd {
    heard: Vec<Entry>,
}

#[tonic::async_trait]
impl Heard for Stationd {
    async fn list(
        &self,
        request: Request<v1::ListHeardRequest>,
    ) -> Result<Response<v1::ListHeardReply>, Status> {
        let port = request.into_inner().port;
        let on_port = |entry: &&Entry| port.is_none() || entry.port.as_deref() == port.as_deref();
        let stations = self.heard.iter().filter(on_port).cloned().map(Into::into).collect();
        Ok(Response::new(v1::ListHeardReply { stations }))
    }
}

pub fn serving(heard: Vec<Entry>) -> Router {
    Server::builder().add_service(HeardServer::new(Stationd { heard }))
}

pub fn list_of(heard: Vec<Entry>) -> List {
    List::over(on_this_runtime(serving(heard))).expect("a client over the socket")
}

pub fn entry(call: &str, port: &str) -> Entry {
    Entry {
        id: id(call),
        port: Some(port.parse::<port::Name>().expect("a port's name")),
        count: 1,
        last_heard: Timestamp::constant(1_700_000_000, 0),
        mode: Mode::Packet,
        digis: Vec::new(),
        frequency: None,
        locator: None,
    }
}
