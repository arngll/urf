// SPDX-License-Identifier: ISC

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use packet_api::packet_server::{Packet, PacketServer};
use packet_api::{
    CloseReply, CloseRequest, Event, FromEngine, Inbound, ListenReply, ListenRequest, Message,
    MonitorRequest, Outbound, PortsReply, PortsRequest, RecvMsgRequest, RoutesReply, RoutesRequest,
    SendMsgReply, SendMsgRequest, StatusReply, StatusRequest, inbound,
};
use tokio_stream::Stream;
use tonic::{Request, Response, Status, Streaming};

use super::*;

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Listened(u64),
    Took(u64),
    HungUp(u64),
}

struct Double {
    heard: mpsc::UnboundedSender<Heard>,
    next: AtomicU64,
    refusing: AtomicU64,
}

type Replies<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

#[tonic::async_trait]
impl Packet for Double {
    type AcceptStream = Replies<FromEngine>;
    type DialStream = Replies<FromEngine>;
    type RecvMsgStream = Replies<Message>;
    type MonitorStream = Replies<Event>;

    async fn listen(&self, _: Request<ListenRequest>) -> Result<Response<ListenReply>, Status> {
        let listener = self.next.fetch_add(1, Ordering::Relaxed);
        let _ = self.heard.send(Heard::Listened(listener));
        Ok(Response::new(ListenReply { listener }))
    }

    async fn accept(
        &self,
        request: Request<Streaming<Inbound>>,
    ) -> Result<Response<Self::AcceptStream>, Status> {
        let mut from_client = request.into_inner();
        let Some(Inbound { message: Some(inbound::Message::Take(take)) }) =
            from_client.message().await?
        else {
            return Err(Status::invalid_argument("the first message must be a take"));
        };
        let _ = self.heard.send(Heard::Took(take.listener));
        if self
            .refusing
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(Status::unavailable("listener closed"));
        }
        Ok(Response::new(Box::pin(tokio_stream::pending())))
    }

    async fn dial(
        &self,
        _: Request<Streaming<Outbound>>,
    ) -> Result<Response<Self::DialStream>, Status> {
        Err(Status::unimplemented("dial"))
    }

    async fn hangup(&self, request: Request<CloseRequest>) -> Result<Response<CloseReply>, Status> {
        let _ = self.heard.send(Heard::HungUp(request.into_inner().listener));
        Ok(Response::new(CloseReply {}))
    }

    async fn send_msg(&self, _: Request<SendMsgRequest>) -> Result<Response<SendMsgReply>, Status> {
        Err(Status::unimplemented("send_msg"))
    }

    async fn recv_msg(
        &self,
        _: Request<RecvMsgRequest>,
    ) -> Result<Response<Self::RecvMsgStream>, Status> {
        Err(Status::unimplemented("recv_msg"))
    }

    async fn ports(&self, _: Request<PortsRequest>) -> Result<Response<PortsReply>, Status> {
        Err(Status::unimplemented("ports"))
    }

    async fn monitor(
        &self,
        _: Request<MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        Err(Status::unimplemented("monitor"))
    }

    async fn routes(&self, _: Request<RoutesRequest>) -> Result<Response<RoutesReply>, Status> {
        Err(Status::unimplemented("routes"))
    }

    async fn status(&self, _: Request<StatusRequest>) -> Result<Response<StatusReply>, Status> {
        Err(Status::unimplemented("status"))
    }
}

async fn serve(refusing: u64) -> (String, mpsc::UnboundedReceiver<Heard>) {
    let (heard, overheard) = mpsc::unbounded_channel();
    let double = Double { heard, next: AtomicU64::new(1), refusing: AtomicU64::new(refusing) };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(PacketServer::from_arc(Arc::new(double)))
            .serve_with_incoming(incoming),
    );
    (address, overheard)
}

async fn next(overheard: &mut mpsc::UnboundedReceiver<Heard>) -> Heard {
    tokio::time::timeout(Duration::from_secs(10), overheard.recv())
        .await
        .expect("the engine heard nothing more")
        .expect("the engine is gone")
}

#[tokio::test]
async fn an_accept_that_fails_closes_its_listener_and_the_tnc_listens_again() {
    let (address, mut overheard) = serve(1).await;
    let client = engine::dial(&address).await.unwrap();
    let (arriving, _arrivals) = mpsc::channel(1);
    let id = station::Id::try_from("N7LEM-7").unwrap();

    let answering = answer_as(client, &address, "vhf", id, arriving, watch::channel(None).1);

    assert_eq!(next(&mut overheard).await, Heard::Listened(1));
    assert_eq!(next(&mut overheard).await, Heard::Took(1));
    assert_eq!(next(&mut overheard).await, Heard::HungUp(1));
    assert_eq!(next(&mut overheard).await, Heard::Listened(2));
    assert_eq!(next(&mut overheard).await, Heard::Took(2));

    answering.stop().await;
    assert_eq!(next(&mut overheard).await, Heard::HungUp(2));
}
