// SPDX-License-Identifier: ISC

use std::time::Duration;

use packet_api::v1;
use packet_api::v1::packet_server::Packet;
use packet_api::v1::station_server::Station;
use tokio_stream::Stream;
use tonic::{Request, Response, Status, Streaming};
use tonic_types::{ErrorDetails, StatusExt};
use urf::listen::connection_of;

use crate::objects::{self, Found, Kind, Refused};

const RETENTION: Duration = Duration::from_secs(300);
const KEEPALIVE: Duration = Duration::from_secs(20);
const DOMAIN: &str = "packet.v1";

#[derive(Clone, Copy)]
pub(crate) struct Offered {
    pub(crate) netrom: bool,
    pub(crate) rose: bool,
    pub(crate) arngll: bool,
}

#[derive(Clone)]
pub(crate) struct Service {
    objects: objects::Handle,
    offered: Offered,
}

impl Service {
    pub(crate) fn new(objects: objects::Handle, offered: Offered) -> Self {
        Self { objects, offered }
    }
}

fn refused(refused: Refused) -> Status {
    let (code, reason, message) = match refused {
        Refused::NotRegistered => (
            tonic::Code::FailedPrecondition,
            v1::ErrorReason::NotRegistered,
            "this connection has not registered",
        ),
        Refused::UnknownDescriptor => {
            (tonic::Code::NotFound, v1::ErrorReason::UnknownDescriptor, "no such object")
        }
        Refused::StaleInstance => (
            tonic::Code::FailedPrecondition,
            v1::ErrorReason::StaleInstance,
            "a descriptor of another instance",
        ),
        Refused::Stopping => {
            (tonic::Code::Unavailable, v1::ErrorReason::Stopping, "packetd is stopping")
        }
    };
    let reason = reason.as_str_name().trim_start_matches("ERROR_REASON_");
    Status::with_error_details(
        code,
        message,
        ErrorDetails::with_error_info(reason, DOMAIN, std::collections::HashMap::new()),
    )
}

fn duration(of: Duration) -> prost_types::Duration {
    prost_types::Duration {
        seconds: i64::try_from(of.as_secs()).unwrap_or(i64::MAX),
        nanos: i32::try_from(of.subsec_nanos()).unwrap_or(0),
    }
}

fn found(found: Found) -> v1::Found {
    let found = match found {
        Found::Forgotten => v1::found::Found::Forgotten(v1::Forgotten {}),
        Found::StaleInstance => v1::found::Found::StaleInstance(v1::StaleInstance {}),
    };
    v1::Found { found: Some(found) }
}

fn closing(object: Option<v1::close_request::Object>) -> Result<(Kind, Vec<u8>), Status> {
    match object {
        Some(v1::close_request::Object::Listener(listener)) => {
            Ok((Kind::Listener, listener.descriptor))
        }
        Some(v1::close_request::Object::Bind(bind)) => Ok((Kind::Bind, bind.descriptor)),
        None => Err(Status::invalid_argument("a close names no object")),
    }
}

fn unserved() -> Status {
    Status::unimplemented("packetd does not serve this yet")
}

type Events<T> = std::pin::Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl Packet for Service {
    type AttachStream = Events<v1::CircuitEvent>;
    type CallsStream = Events<v1::CallsEvent>;
    type DatagramStream = Events<v1::DatagramEvent>;
    type MonitorStream = Events<v1::MonitorEvent>;

    async fn register(
        &self,
        request: Request<v1::RegisterRequest>,
    ) -> Result<Response<v1::RegisterReply>, Status> {
        let on = connection_of(&request)?;
        let resume = request.into_inner().resume.map(|client| client.descriptor);
        let registered = self.objects.register(on, resume).await.map_err(refused)?;
        Ok(Response::new(v1::RegisterReply {
            client: Some(v1::Client { descriptor: registered.client }),
            instance: self.objects.instance().0.to_vec(),
            grace: Some(duration(self.objects.grace())),
            retention: Some(duration(RETENTION)),
            resumed: registered.resumed,
        }))
    }

    async fn unregister(
        &self,
        request: Request<v1::UnregisterRequest>,
    ) -> Result<Response<v1::UnregisterReply>, Status> {
        let client =
            request.into_inner().client.map(|client| client.descriptor).unwrap_or_default();
        self.objects.unregister(client).await.map_err(refused)?;
        Ok(Response::new(v1::UnregisterReply {}))
    }

    async fn close(
        &self,
        request: Request<v1::CloseRequest>,
    ) -> Result<Response<v1::CloseReply>, Status> {
        let on = connection_of(&request)?;
        let (kind, descriptor) = closing(request.into_inner().object)?;
        let closed = self.objects.close(on, kind, descriptor).await.map_err(refused)?;
        Ok(Response::new(v1::CloseReply { found: Some(found(closed)) }))
    }

    async fn connect(
        &self,
        _: Request<v1::ConnectRequest>,
    ) -> Result<Response<v1::ConnectReply>, Status> {
        Err(unserved())
    }

    async fn attach(
        &self,
        _: Request<Streaming<v1::AttachUp>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        Err(unserved())
    }

    async fn set_options(
        &self,
        _: Request<v1::SetOptionsRequest>,
    ) -> Result<Response<v1::SetOptionsReply>, Status> {
        Err(unserved())
    }

    async fn disconnect(
        &self,
        _: Request<v1::DisconnectRequest>,
    ) -> Result<Response<v1::DisconnectReply>, Status> {
        Err(unserved())
    }

    async fn abort(
        &self,
        _: Request<v1::AbortRequest>,
    ) -> Result<Response<v1::AbortReply>, Status> {
        Err(unserved())
    }

    async fn listen(
        &self,
        _: Request<v1::ListenRequest>,
    ) -> Result<Response<v1::ListenReply>, Status> {
        Err(unserved())
    }

    async fn calls(
        &self,
        _: Request<v1::CallsRequest>,
    ) -> Result<Response<Self::CallsStream>, Status> {
        Err(unserved())
    }

    async fn accept(
        &self,
        _: Request<v1::AcceptRequest>,
    ) -> Result<Response<v1::AcceptReply>, Status> {
        Err(unserved())
    }

    async fn refuse(
        &self,
        _: Request<v1::RefuseRequest>,
    ) -> Result<Response<v1::RefuseReply>, Status> {
        Err(unserved())
    }

    async fn bind(&self, _: Request<v1::BindRequest>) -> Result<Response<v1::BindReply>, Status> {
        Err(unserved())
    }

    async fn datagram(
        &self,
        _: Request<Streaming<v1::DatagramUp>>,
    ) -> Result<Response<Self::DatagramStream>, Status> {
        Err(unserved())
    }

    async fn monitor(
        &self,
        _: Request<v1::MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        Err(unserved())
    }
}

#[tonic::async_trait]
impl Station for Service {
    async fn configure(
        &self,
        _: Request<v1::ConfigureRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        Err(unserved())
    }

    async fn configuration(
        &self,
        _: Request<v1::ConfigurationRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        Err(unserved())
    }

    async fn info(&self, _: Request<v1::InfoRequest>) -> Result<Response<v1::InfoReply>, Status> {
        Ok(Response::new(v1::InfoReply {
            instance: self.objects.instance().0.to_vec(),
            software: concat!("packetd ", env!("CARGO_PKG_VERSION")).to_owned(),
            ax25: true,
            netrom: self.offered.netrom,
            rose: self.offered.rose,
            arngll: self.offered.arngll,
            max_queued: u32::try_from(crate::session::UP_CAPACITY).unwrap_or(u32::MAX),
            keepalive: Some(duration(KEEPALIVE)),
        }))
    }

    async fn ports(
        &self,
        _: Request<v1::PortsRequest>,
    ) -> Result<Response<v1::PortsReply>, Status> {
        Err(unserved())
    }

    async fn routes(
        &self,
        _: Request<v1::RoutesRequest>,
    ) -> Result<Response<v1::RoutesReply>, Status> {
        Err(unserved())
    }

    async fn objects(
        &self,
        _: Request<v1::ObjectsRequest>,
    ) -> Result<Response<v1::ObjectsReply>, Status> {
        Ok(Response::new(v1::ObjectsReply::default()))
    }
}

#[cfg(test)]
mod tests;
