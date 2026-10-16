// SPDX-License-Identifier: ISC

use std::io::Read;
use std::pin::Pin;
use std::sync::Arc;

use packet_api::v1;
use packet_api::v1::packet_server::{Packet, PacketServer};
use tokio_stream::Stream;
use tonic::{Request, Response, Status, Streaming};
use urf::types::station;

use super::*;
use crate::config::Streams;

#[derive(Debug, PartialEq, Eq)]
enum Heard {
    Listened,
    Monitored,
}

struct Double {
    heard: mpsc::UnboundedSender<Heard>,
}

type Replies<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

fn no<T>(what: &str) -> Result<T, Status> {
    Err(Status::unimplemented(what.to_owned()))
}

#[tonic::async_trait]
impl Packet for Double {
    type AttachStream = Replies<v1::CircuitEvent>;
    type CallsStream = Replies<v1::CallsEvent>;
    type DatagramStream = Replies<v1::DatagramEvent>;
    type MonitorStream = Replies<v1::MonitorEvent>;

    async fn register(
        &self,
        _: Request<v1::RegisterRequest>,
    ) -> Result<Response<v1::RegisterReply>, Status> {
        Ok(Response::new(v1::RegisterReply::default()))
    }
    async fn unregister(
        &self,
        _: Request<v1::UnregisterRequest>,
    ) -> Result<Response<v1::UnregisterReply>, Status> {
        no("unregister")
    }
    async fn connect(
        &self,
        _: Request<v1::ConnectRequest>,
    ) -> Result<Response<v1::ConnectReply>, Status> {
        no("connect")
    }
    async fn attach(
        &self,
        _: Request<Streaming<v1::AttachUp>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        no("attach")
    }
    async fn set_options(
        &self,
        _: Request<v1::SetOptionsRequest>,
    ) -> Result<Response<v1::SetOptionsReply>, Status> {
        no("set_options")
    }
    async fn disconnect(
        &self,
        _: Request<v1::DisconnectRequest>,
    ) -> Result<Response<v1::DisconnectReply>, Status> {
        no("disconnect")
    }
    async fn abort(
        &self,
        _: Request<v1::AbortRequest>,
    ) -> Result<Response<v1::AbortReply>, Status> {
        no("abort")
    }
    async fn listen(
        &self,
        _: Request<v1::ListenRequest>,
    ) -> Result<Response<v1::ListenReply>, Status> {
        let _ = self.heard.send(Heard::Listened);
        no("listen")
    }
    async fn calls(
        &self,
        _: Request<v1::CallsRequest>,
    ) -> Result<Response<Self::CallsStream>, Status> {
        no("calls")
    }
    async fn accept(
        &self,
        _: Request<v1::AcceptRequest>,
    ) -> Result<Response<v1::AcceptReply>, Status> {
        no("accept")
    }
    async fn refuse(
        &self,
        _: Request<v1::RefuseRequest>,
    ) -> Result<Response<v1::RefuseReply>, Status> {
        no("refuse")
    }
    async fn bind(&self, _: Request<v1::BindRequest>) -> Result<Response<v1::BindReply>, Status> {
        no("bind")
    }
    async fn datagram(
        &self,
        _: Request<Streaming<v1::DatagramUp>>,
    ) -> Result<Response<Self::DatagramStream>, Status> {
        no("datagram")
    }
    async fn close(
        &self,
        _: Request<v1::CloseRequest>,
    ) -> Result<Response<v1::CloseReply>, Status> {
        no("close")
    }
    async fn monitor(
        &self,
        _: Request<v1::MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        let _ = self.heard.send(Heard::Monitored);
        no("monitor")
    }
}

async fn serve() -> (String, mpsc::UnboundedReceiver<Heard>) {
    let (heard, overheard) = mpsc::unbounded_channel();
    let double = Double { heard };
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
