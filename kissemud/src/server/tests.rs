// SPDX-License-Identifier: ISC

use std::io::Read;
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
use urf::types::station;

use super::*;
use crate::config::Streams;

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Listened(u64),
    Took(u64),
    HungUp(u64),
    Monitored,
}

struct Double {
    heard: mpsc::UnboundedSender<Heard>,
    next: AtomicU64,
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
        let _ = self.heard.send(Heard::Monitored);
        Err(Status::unimplemented("monitor"))
    }

    async fn routes(&self, _: Request<RoutesRequest>) -> Result<Response<RoutesReply>, Status> {
        Err(Status::unimplemented("routes"))
    }

    async fn status(&self, _: Request<StatusRequest>) -> Result<Response<StatusReply>, Status> {
        Err(Status::unimplemented("status"))
    }
}

async fn serve() -> (String, mpsc::UnboundedReceiver<Heard>) {
    let (heard, overheard) = mpsc::unbounded_channel();
    let double = Double { heard, next: AtomicU64::new(1) };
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

async fn read_until(terminal: std::fs::File, needle: &'static str) -> (std::fs::File, String) {
    let reading = tokio::task::spawn_blocking(move || {
        let mut terminal = terminal;
        let mut seen = String::new();
        let mut buf = [0u8; 256];
        while !seen.contains(needle) {
            let n = terminal.read(&mut buf).unwrap();
            assert_ne!(n, 0, "the PTY closed before {needle:?}; seen {seen:?}");
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        (terminal, seen)
    });
    tokio::time::timeout(Duration::from_secs(10), reading)
        .await
        .unwrap_or_else(|_| panic!("no {needle:?} on the PTY"))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tnc_asks_the_engine_for_no_listener_at_its_callsign_or_at_a_new_mycall() {
    let (address, mut overheard) = serve().await;
    let dir = tempfile::tempdir().unwrap();
    let pty_path = dir.path().join("tnc0");
    let master = open_pty(&PtyConfig { symlink_path: pty_path.clone() }).unwrap();
    let config = Port {
        enabled: true,
        pty_path: pty_path.clone(),
        streams: Streams::default(),
        id: station::Id::try_from("N7LEM-7").unwrap(),
        port: "vhf".into(),
        mode: Mode::Tnc2,
    };
    let emulating = tokio::spawn(tnc_emu_loop(master, config, address));

    let terminal = std::fs::OpenOptions::new().read(true).write(true).open(&pty_path).unwrap();
    let (mut terminal, _) = read_until(terminal, "cmd: ").await;
    std::io::Write::write_all(&mut terminal, b"ECHO OFF\rMYCALL W1AW\rMON ON\r").unwrap();
    let (_terminal, seen) = read_until(terminal, "monitor\r\ncmd: ").await;

    assert_eq!(seen, "ECHO OFFcmd: cmd: *** MONITOR FAILED: the engine refused: monitor\r\ncmd: ");
    let mut heard = Vec::new();
    while let Ok(what) = overheard.try_recv() {
        heard.push(what);
    }
    assert_eq!(heard, [Heard::Monitored]);
    emulating.abort();
}
