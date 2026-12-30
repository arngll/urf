// SPDX-License-Identifier: ISC

use station_api::v1;
use tonic::transport::Channel;

use super::Error;
use crate::dial::Address;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, strum::Display, strum::EnumIter)]
#[strum(serialize_all = "lowercase")]
pub enum Service {
    Userd,
    Messagesd,
    Chatd,
    Packetd,
    Webd,
    TtyLink,
    Stationd,
}

impl From<Service> for v1::Service {
    fn from(service: Service) -> Self {
        match service {
            Service::Userd => Self::Userd,
            Service::Messagesd => Self::Messagesd,
            Service::Chatd => Self::Chatd,
            Service::Packetd => Self::Packetd,
            Service::Webd => Self::Webd,
            Service::TtyLink => Self::Ttylink,
            Service::Stationd => Self::Stationd,
        }
    }
}

impl TryFrom<v1::Service> for Service {
    type Error = Error;

    fn try_from(service: v1::Service) -> Result<Self, Error> {
        match service {
            v1::Service::Unspecified => Err(Error::Malformed("service")),
            v1::Service::Userd => Ok(Self::Userd),
            v1::Service::Messagesd => Ok(Self::Messagesd),
            v1::Service::Chatd => Ok(Self::Chatd),
            v1::Service::Packetd => Ok(Self::Packetd),
            v1::Service::Webd => Ok(Self::Webd),
            v1::Service::Ttylink => Ok(Self::TtyLink),
            v1::Service::Stationd => Ok(Self::Stationd),
        }
    }
}

#[derive(Clone)]
pub struct Lookup {
    client: v1::lookup_client::LookupClient<Channel>,
}

impl Lookup {
    pub(super) fn new(channel: Channel) -> Self {
        Self { client: v1::lookup_client::LookupClient::new(channel) }
    }

    pub async fn find(&self, service: Service) -> Result<Address, Error> {
        let request = v1::FindRequest { service: v1::Service::from(service).into() };
        let reply = self.client.clone().find(request).await?.into_inner();
        reply.address.parse().map_err(|_| Error::Malformed("service address"))
    }
}
