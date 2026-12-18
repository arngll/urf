// SPDX-License-Identifier: ISC

use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use packet_api::v1;
use packet_api::v1::packet_server::{Packet, PacketServer};
use packet_api::v1::station_server::{Station, StationServer};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_stream::wrappers::TcpListenerStream;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status};

use crate::types::port;
use crate::wire::link::{Offers, Port};

#[derive(Default)]
pub struct Double {
    pub called: Option<mpsc::UnboundedSender<&'static str>>,
}

impl Double {
    fn called(&self, what: &'static str) {
        if let Some(called) = &self.called {
            let _ = called.send(what);
        }
    }

    fn refuses(&self, what: &'static str) -> Status {
        self.called(what);
        Status::unimplemented(what)
    }
}

fn wire(name: port::Name) -> v1::Port {
    Port { name, offers: Offers::Wire, bit_rate: 1200, largest_frame: 330, arngll_protocol: None }
        .into()
}

#[tonic::async_trait]
impl Packet for Double {
    type RegisterStream = Pin<Box<dyn Stream<Item = Result<v1::RegisterReply, Status>> + Send>>;
    type MonitorStream = tokio_stream::Empty<Result<v1::MonitorEvent, Status>>;

    async fn register(
        &self,
        _: Request<v1::RegisterRequest>,
    ) -> Result<Response<Self::RegisterStream>, Status> {
        self.called("register");
        let reply = v1::RegisterReply {
            client: Some(v1::Client { descriptor: Bytes::from_static(&[1]) }),
            instance: Bytes::from_static(&[0; 16]),
        };
        let open = tokio_stream::once(Ok(reply)).chain(tokio_stream::pending());
        Ok(Response::new(Box::pin(open)))
    }

    async fn monitor(
        &self,
        _: Request<v1::MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        Err(self.refuses("monitor"))
    }

    async fn bind(&self, _: Request<v1::BindRequest>) -> Result<Response<v1::Bound>, Status> {
        Err(self.refuses("bind"))
    }

    async fn close(
        &self,
        _: Request<v1::CloseRequest>,
    ) -> Result<Response<v1::CloseReply>, Status> {
        Err(self.refuses("close"))
    }

    async fn answer(
        &self,
        _: Request<v1::AnswerRequest>,
    ) -> Result<Response<v1::AnswerReply>, Status> {
        Err(self.refuses("answer"))
    }

    async fn reject(
        &self,
        _: Request<v1::RejectRequest>,
    ) -> Result<Response<v1::RejectReply>, Status> {
        Err(self.refuses("reject"))
    }

    async fn abort(
        &self,
        _: Request<v1::AbortRequest>,
    ) -> Result<Response<v1::AbortReply>, Status> {
        Err(self.refuses("abort"))
    }

    async fn set_groups(
        &self,
        _: Request<v1::SetGroupsRequest>,
    ) -> Result<Response<v1::SetGroupsReply>, Status> {
        Err(self.refuses("set_groups"))
    }

    async fn send_pkt(
        &self,
        _: Request<v1::SendPktRequest>,
    ) -> Result<Response<v1::SendPktReply>, Status> {
        Err(self.refuses("send_pkt"))
    }

    async fn circuit_stat(
        &self,
        _: Request<v1::CircuitStatRequest>,
    ) -> Result<Response<v1::CircuitStatReply>, Status> {
        Err(self.refuses("circuit_stat"))
    }
}

#[tonic::async_trait]
impl Station for Double {
    async fn ports(
        &self,
        _: Request<v1::PortsRequest>,
    ) -> Result<Response<v1::PortsReply>, Status> {
        let vhf = port::Name::parse("vhf").expect("a port name");
        Ok(Response::new(v1::PortsReply { ports: vec![wire(vhf), wire(port::Name::local())] }))
    }

    async fn configure(
        &self,
        _: Request<v1::ConfigureRequest>,
    ) -> Result<Response<v1::ConfigureReply>, Status> {
        Err(self.refuses("configure"))
    }

    async fn configuration(
        &self,
        _: Request<v1::ConfigurationRequest>,
    ) -> Result<Response<v1::ConfigurationReply>, Status> {
        Err(self.refuses("configuration"))
    }

    async fn neighbor_add(
        &self,
        _: Request<v1::NeighborAddRequest>,
    ) -> Result<Response<v1::NeighborAddReply>, Status> {
        Err(self.refuses("neighbor_add"))
    }

    async fn neighbor_remove(
        &self,
        _: Request<v1::NeighborRemoveRequest>,
    ) -> Result<Response<v1::NeighborRemoveReply>, Status> {
        Err(self.refuses("neighbor_remove"))
    }

    async fn neighbor_stat(
        &self,
        _: Request<v1::NeighborStatRequest>,
    ) -> Result<Response<v1::NeighborStatReply>, Status> {
        Err(self.refuses("neighbor_stat"))
    }

    async fn route_add(
        &self,
        _: Request<v1::RouteAddRequest>,
    ) -> Result<Response<v1::RouteAddReply>, Status> {
        Err(self.refuses("route_add"))
    }

    async fn route_remove(
        &self,
        _: Request<v1::RouteRemoveRequest>,
    ) -> Result<Response<v1::RouteRemoveReply>, Status> {
        Err(self.refuses("route_remove"))
    }

    async fn route_stat(
        &self,
        _: Request<v1::RouteStatRequest>,
    ) -> Result<Response<v1::RouteStatReply>, Status> {
        Err(self.refuses("route_stat"))
    }

    async fn info(&self, _: Request<v1::InfoRequest>) -> Result<Response<v1::InfoReply>, Status> {
        Err(self.refuses("info"))
    }

    async fn objects(
        &self,
        _: Request<v1::ObjectsRequest>,
    ) -> Result<Response<v1::ObjectsReply>, Status> {
        Err(self.refuses("objects"))
    }
}

pub async fn serve_at(double: Double) -> crate::dial::Address {
    serve_on(double, TcpListener::bind("127.0.0.1:0").await.unwrap())
}

pub fn serve_on(double: Double, listener: TcpListener) -> crate::dial::Address {
    let double = Arc::new(double);
    let address = listener.local_addr().unwrap().into();
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(PacketServer::from_arc(double.clone()))
            .add_service(StationServer::from_arc(double))
            .serve_with_incoming(TcpListenerStream::new(listener)),
    );
    address
}
