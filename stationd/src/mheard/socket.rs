// SPDX-License-Identifier: ISC

use std::path::Path;

use station_api::v1;
use station_api::v1::heard_server::{Heard, HeardServer};
use tonic::transport::Server;
use tonic::{Request, Response, Status};

use super::Handle;
use urf::packet::wire::Malformed;
use urf::port;
use urf::service::{asked, well_formed};
use urf_store::StoreError;

pub(crate) fn serve(path: &Path, mheard: Handle) -> std::io::Result<()> {
    stationd::sockets::serve(path, Server::builder().add_service(HeardServer::new(mheard)))
}

fn unread(error: &StoreError) -> Status {
    log::error!("cannot read the heard list: {error}");
    Status::internal("the heard list cannot be read")
}

#[tonic::async_trait]
impl Heard for Handle {
    async fn list(
        &self,
        request: Request<v1::ListHeardRequest>,
    ) -> Result<Response<v1::ListHeardReply>, Status> {
        let port = request.into_inner().port.as_deref().map(str::parse::<port::Name>).transpose();
        let port = well_formed(port.map_err(|e| Malformed::new("port", e)))?;
        let heard = asked(self, unread, move |mheard| match &port {
            Some(port) => mheard.entries_for_port(port),
            None => mheard.all_entries(),
        });
        let stations = heard.await?.into_iter().map(Into::into).collect();
        Ok(Response::new(v1::ListHeardReply { stations }))
    }
}

#[cfg(test)]
mod tests;
