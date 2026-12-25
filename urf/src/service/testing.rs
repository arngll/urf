// SPDX-License-Identifier: ISC

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::process::Command;

use station_api::v1;
use tokio::runtime::Runtime;
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use super::{Inherited, pass};
use crate::dial::Address;
use crate::stationd::testing::serve_station;

pub struct Stationd {
    serving: Option<Runtime>,
}

struct Packetd(Address);

#[tonic::async_trait]
impl v1::lookup_server::Lookup for Packetd {
    async fn find(
        &self,
        request: Request<v1::FindRequest>,
    ) -> Result<Response<v1::FindReply>, Status> {
        match request.into_inner().service() {
            v1::Service::Packetd => {
                Ok(Response::new(v1::FindReply { address: self.0.to_string() }))
            }
            other => Err(Status::not_found(format!("this station runs no {other:?}"))),
        }
    }
}

impl Stationd {
    pub fn starting(command: &mut Command, stanza: &str, packetd: Address) -> Self {
        let (stdin, mut block) = std::io::pipe().expect("a pipe");
        block.write_all(stanza.as_bytes()).expect("a stanza that fits in a pipe");
        let (ours, theirs) = UnixStream::pair().expect("a socket pair");
        let inherited = Inherited { station: theirs.into(), listener: None, passed: None };
        pass(inherited, command.stdin(stdin)).expect("the station socket");
        let serving = Runtime::new().expect("a runtime");
        let lookup = v1::lookup_server::LookupServer::new(Packetd(packetd));
        serving.spawn(serve_station(Server::builder().add_service(lookup), ours));
        Self { serving: Some(serving) }
    }
}

impl Drop for Stationd {
    fn drop(&mut self) {
        if let Some(serving) = self.serving.take() {
            serving.shutdown_background();
        }
    }
}
