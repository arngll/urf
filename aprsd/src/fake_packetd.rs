// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::path::Path;
use std::pin::Pin;
use std::sync::Mutex;

use packet_api::packet_server::{Packet, PacketServer};
use packet_api::{
    CloseReply, CloseRequest, Event, FromEngine, Inbound, ListenReply, ListenRequest, Message,
    MonitorRequest, Outbound, Port, PortsReply, PortsRequest, RecvMsgRequest, RoutesReply,
    RoutesRequest, SendMsgReply, SendMsgRequest, StatusReply, StatusRequest,
};
use tokio::sync::mpsc;
use tokio_stream::{Stream, StreamExt};
use tonic::{Request, Response, Status, Streaming};

type Replies<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

pub(crate) enum Subscription {
    Ends(Message),
    Holds(Message),
}

pub(crate) struct Engine {
    ports: Vec<String>,
    subscriptions: Mutex<VecDeque<Subscription>>,
    asked: mpsc::UnboundedSender<RecvMsgRequest>,
}

impl Engine {
    pub(crate) fn new(
        ports: &[&str],
        subscriptions: impl IntoIterator<Item = Subscription>,
    ) -> (Self, mpsc::UnboundedReceiver<RecvMsgRequest>) {
        let (asked, requests) = mpsc::unbounded_channel();
        let engine = Self {
            ports: ports.iter().map(|&p| p.to_owned()).collect(),
            subscriptions: Mutex::new(subscriptions.into_iter().collect()),
            asked,
        };
        (engine, requests)
    }
}

pub(crate) struct Served(Option<tokio::runtime::Runtime>);

impl Drop for Served {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

pub(crate) fn serve(at: &Path, engine: Engine) -> Served {
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let _ = std::fs::remove_file(at);
    let listener = {
        let _entered = runtime.enter();
        tokio::net::UnixListener::bind(at).unwrap()
    };
    runtime.spawn(
        tonic::transport::Server::builder()
            .add_service(PacketServer::new(engine))
            .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener)),
    );
    Served(Some(runtime))
}

fn unused<T>() -> Result<T, Status> {
    Err(Status::unimplemented("aprsd does not ask for this"))
}

#[tonic::async_trait]
impl Packet for Engine {
    type AcceptStream = Replies<FromEngine>;
    type DialStream = Replies<FromEngine>;
    type RecvMsgStream = Replies<Message>;
    type MonitorStream = Replies<Event>;

    async fn listen(&self, _: Request<ListenRequest>) -> Result<Response<ListenReply>, Status> {
        unused()
    }

    async fn accept(
        &self,
        _: Request<Streaming<Inbound>>,
    ) -> Result<Response<Self::AcceptStream>, Status> {
        unused()
    }

    async fn dial(
        &self,
        _: Request<Streaming<Outbound>>,
    ) -> Result<Response<Self::DialStream>, Status> {
        unused()
    }

    async fn hangup(&self, _: Request<CloseRequest>) -> Result<Response<CloseReply>, Status> {
        unused()
    }

    async fn send_msg(&self, _: Request<SendMsgRequest>) -> Result<Response<SendMsgReply>, Status> {
        unused()
    }

    async fn recv_msg(
        &self,
        request: Request<RecvMsgRequest>,
    ) -> Result<Response<Self::RecvMsgStream>, Status> {
        let _ = self.asked.send(request.into_inner());
        let next = self.subscriptions.lock().unwrap().pop_front();
        let stream: Self::RecvMsgStream = match next {
            Some(Subscription::Ends(message)) => Box::pin(tokio_stream::iter([Ok(message)])),
            Some(Subscription::Holds(message)) => {
                Box::pin(tokio_stream::iter([Ok(message)]).chain(tokio_stream::pending()))
            }
            None => Box::pin(tokio_stream::pending()),
        };
        Ok(Response::new(stream))
    }

    async fn ports(&self, _: Request<PortsRequest>) -> Result<Response<PortsReply>, Status> {
        let ports = self.ports.iter().map(|name| Port { name: name.clone(), ..Port::default() });
        Ok(Response::new(PortsReply { ports: ports.collect() }))
    }

    async fn monitor(
        &self,
        _: Request<MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        unused()
    }

    async fn routes(&self, _: Request<RoutesRequest>) -> Result<Response<RoutesReply>, Status> {
        unused()
    }

    async fn status(&self, _: Request<StatusRequest>) -> Result<Response<StatusReply>, Status> {
        unused()
    }
}
