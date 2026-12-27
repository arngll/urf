// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use station_api::v1;
use station_api::v1::lookup_server::LookupServer;
use strum::IntoEnumIterator;
use tokio_util::sync::DropGuard;
use tonic::transport::Server;
use tonic::{Code, Request, Response, Status};

use urf::dial::Address;
use urf::stationd::Error;
use urf::stationd::lookup::{Lookup, Service};

use super::served;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Directory {
    running: Arc<BTreeMap<Service, Address>>,
}

impl FromIterator<(Service, Address)> for Directory {
    fn from_iter<I: IntoIterator<Item = (Service, Address)>>(running: I) -> Self {
        Self { running: Arc::new(running.into_iter().collect()) }
    }
}

impl Directory {
    pub async fn found_by(lookup: &Lookup) -> Result<Self, Error> {
        Self::of(Service::iter(), lookup).await
    }

    pub async fn of(
        services: impl IntoIterator<Item = Service>,
        lookup: &Lookup,
    ) -> Result<Self, Error> {
        let mut running = BTreeMap::new();
        for service in services {
            match lookup.find(service).await {
                Ok(address) => {
                    running.insert(service, address);
                }
                Err(Error::Status(status)) if status.code() == Code::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Self { running: Arc::new(running) })
    }

    pub fn serve(&self) -> std::io::Result<(UnixStream, DropGuard)> {
        served(Server::builder().add_service(LookupServer::new(self.clone())))
    }

    pub fn get(&self, service: Service) -> Option<&Address> {
        self.running.get(&service)
    }
}

#[tonic::async_trait]
impl v1::lookup_server::Lookup for Directory {
    async fn find(
        &self,
        request: Request<v1::FindRequest>,
    ) -> Result<Response<v1::FindReply>, Status> {
        let service = Service::try_from(request.into_inner().service())
            .map_err(|_| Status::invalid_argument("the request names no service"))?;
        let address = self
            .get(service)
            .ok_or_else(|| Status::not_found(format!("this station does not run {service}")))?;
        Ok(Response::new(v1::FindReply { address: address.to_string() }))
    }
}

#[cfg(test)]
mod tests;
