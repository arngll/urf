// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::sync::Arc;

use station_api::v1;
use tonic::{Request, Response, Status};

use urf::dial::Address;
use urf::station::lookup::Service;

#[derive(Debug, Clone, Default)]
pub struct Directory {
    running: Arc<BTreeMap<Service, Address>>,
}

impl FromIterator<(Service, Address)> for Directory {
    fn from_iter<I: IntoIterator<Item = (Service, Address)>>(running: I) -> Self {
        Self { running: Arc::new(running.into_iter().collect()) }
    }
}

impl Directory {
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
