// SPDX-License-Identifier: ISC

//! Design: [session-interface](/docs/sessiond/design/session-interface.md),
//! [session-daemon](/docs/sessiond/design/session-daemon.md)

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use packet_api::packet_server::{Packet, PacketServer};
use packet_api::{
    CircuitStatus, CloseReply, CloseRequest, Established, Event, Failed, FailureReason, FromEngine,
    Inbound, ListenReply, ListenRequest, ListenerStatus, Message, MonitorRequest, Outbound,
    PortsReply, PortsRequest, RecvMsgRequest, RoutesReply, RoutesRequest, SendMsgReply,
    SendMsgRequest, Socket, StatusReply, StatusRequest, from_engine, inbound, listen_request,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::{Stream, StreamExt};
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status, Streaming};

use urf::auth::AuthService;
use urf::circuit::{self, Circuit, Received, Sender};
use urf::transport::Protocol;
use urf::types::config::sessions;
use urf::types::station;

use crate::sync::{AtomicU64, Mutex, MutexGuard};

mod ssh;
mod telnet;

#[cfg(all(test, sessiond_loom))]
mod loom_models;

#[cfg(test)]
mod tests;

const DEFAULT_BACKLOG: usize = 16;
const CIRCUIT_QUEUE: usize = 32;
const RADIO: &str = "usrv speaks telnet and SSH; the radio protocols are ukza's to serve";
const OUTBOUND: &str = "usrv answers callers; outbound circuits are ukza's to open";

enum Terminal {
    Telnet(packet_api::TelnetListen),
    Ssh(packet_api::SshListen),
}

struct Offer {
    protocol: Protocol,
    remote: SocketAddr,
    local: SocketAddr,
    user: station::Id,
    authenticated: bool,
    local_echo: bool,
    circuit: Circuit,
}

#[derive(Clone)]
pub struct Service {
    inner: Arc<Inner>,
}

struct Inner {
    auth: AuthService,
    listeners: Mutex<HashMap<u64, Listener>>,
    circuits: Mutex<HashMap<u64, Live>>,
    next_listener: AtomicU64,
    next_circuit: AtomicU64,
    next_connection: AtomicU64,
}

struct Listener {
    owner: Connection,
    protocol: Protocol,
    address: SocketAddr,
    backlog: usize,
    sender: async_channel::Sender<Offer>,
    offers: async_channel::Receiver<Offer>,
    stop: CancellationToken,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

struct Live {
    protocol: Protocol,
    remote: SocketAddr,
    local: SocketAddr,
    user: station::Id,
    opened: jiff::Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Connection(u64);

impl Service {
    pub fn new(auth: AuthService) -> Self {
        Self {
            inner: Arc::new(Inner {
                auth,
                listeners: Mutex::new(HashMap::new()),
                circuits: Mutex::new(HashMap::new()),
                next_listener: AtomicU64::new(1),
                next_circuit: AtomicU64::new(1),
                next_connection: AtomicU64::new(1),
            }),
        }
    }

    fn listeners(&self) -> MutexGuard<'_, HashMap<u64, Listener>> {
        self.inner.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn circuits(&self) -> MutexGuard<'_, HashMap<u64, Live>> {
        self.inner.circuits.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn connection_lost(&self, connection: Connection) {
        self.listeners().retain(|_, listener| listener.owner != connection);
    }

    fn incoming<IO, S>(
        &self,
        listener: S,
    ) -> impl Stream<Item = std::io::Result<Accepted<IO>>> + Send + 'static
    where
        S: Stream<Item = std::io::Result<IO>> + Send + 'static,
        IO: Send + 'static,
    {
        let service = self.clone();
        listener.map(move |accepted| {
            accepted.map(|io| Accepted {
                io,
                connection: Connection(
                    service.inner.next_connection.fetch_add(1, Ordering::Relaxed),
                ),
                service: service.clone(),
            })
        })
    }

    fn start(
        &self,
        owner: Connection,
        listen: listen_request::Listen,
        backlog: usize,
    ) -> Result<u64, Box<Status>> {
        let terminal = match listen {
            listen_request::Listen::Telnet(telnet) => Terminal::Telnet(telnet),
            listen_request::Listen::Ssh(ssh) => Terminal::Ssh(ssh),
            listen_request::Listen::Ax25(_)
            | listen_request::Listen::Netrom(_)
            | listen_request::Listen::Inp3(_)
            | listen_request::Listen::Rose(_) => return Err(Status::unimplemented(RADIO).into()),
        };
        let (protocol, socket, service) = match &terminal {
            Terminal::Telnet(telnet) => {
                (Protocol::Telnet, telnet.address.as_ref(), telnet.service.clone())
            }
            Terminal::Ssh(ssh) => (Protocol::Ssh, ssh.address.as_ref(), ssh.service.clone()),
        };
        let socket =
            socket.ok_or_else(|| Status::invalid_argument("the listen names no address"))?;
        let address: SocketAddr = socket.address.parse().map_err(|_| {
            Status::invalid_argument(format!("\"{}\" is not a socket address", socket.address))
        })?;
        if self.listeners().values().any(|l| l.address == address) {
            return Err(Status::already_exists(format!("{address} is already listened on")).into());
        }
        let bound = std::net::TcpListener::bind(address)
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
            .and_then(tokio::net::TcpListener::from_std)
            .map_err(|e| Status::failed_precondition(format!("cannot listen on {address}: {e}")))?;
        let address = bound.local_addr().unwrap_or(address);

        let (sender, receiver) = async_channel::bounded(backlog);
        let stop = CancellationToken::new();
        let auth = self.inner.auth.clone();
        match terminal {
            Terminal::Telnet(telnet) => {
                let tls = match telnet.tls {
                    None => None,
                    Some(tls) if tls.cert.is_empty() && tls.key.is_empty() => {
                        let hostname = auth.node_id().to_string();
                        Some(urf::tls::generate_self_signed(&hostname).map_err(|e| {
                            Status::failed_precondition(format!("TLS for {address}: {e}"))
                        })?)
                    }
                    Some(tls) => Some(
                        urf::tls::load_from_pem(
                            std::path::Path::new(&tls.cert),
                            std::path::Path::new(&tls.key),
                        )
                        .map_err(|e| Status::invalid_argument(format!("TLS for {address}: {e}")))?,
                    ),
                };
                telnet::run(bound, address, tls, telnet.srp, auth, sender.clone(), stop.clone());
            }
            Terminal::Ssh(ssh) => {
                let key = ssh::host_key(&ssh.host_key)
                    .map_err(|e| Status::failed_precondition(format!("SSH on {address}: {e}")))?;
                ssh::run(bound, address, key, auth, sender.clone(), stop.clone());
            }
        }

        let id = self.register(Listener {
            owner,
            protocol,
            address,
            backlog,
            sender,
            offers: receiver,
            stop,
        });
        log::info!("{service} is listening for {protocol} on {address} (listener {id})");
        Ok(id)
    }

    fn register(&self, listener: Listener) -> u64 {
        let id = self.inner.next_listener.fetch_add(1, Ordering::Relaxed);
        self.listeners().insert(id, listener);
        id
    }

    fn admit(&self, live: Live) -> u64 {
        let id = self.inner.next_circuit.fetch_add(1, Ordering::Relaxed);
        self.circuits().insert(id, live);
        id
    }
}

fn wire_protocol(protocol: Protocol) -> packet_api::Protocol {
    match protocol {
        Protocol::Ax25 => packet_api::Protocol::Ax25,
        Protocol::Netrom => packet_api::Protocol::Netrom,
        Protocol::Inp3 => packet_api::Protocol::Inp3,
        Protocol::Rose => packet_api::Protocol::Rose,
        Protocol::Telnet => packet_api::Protocol::Telnet,
        Protocol::Ssh => packet_api::Protocol::Ssh,
        Protocol::Sftp => packet_api::Protocol::Sftp,
    }
}

fn wire_socket(address: SocketAddr) -> packet_api::Address {
    packet_api::Address {
        address: Some(packet_api::address::Address::Socket(Socket {
            address: address.to_string(),
        })),
    }
}

fn connection_of<T>(request: &Request<T>) -> Result<Connection, Box<Status>> {
    request
        .extensions()
        .get::<Connection>()
        .copied()
        .ok_or_else(|| Box::new(Status::internal("a request from no connection")))
}

type Answered = Pin<Box<dyn Stream<Item = Result<FromEngine, Status>> + Send>>;

fn refused(reason: FailureReason, detail: String) -> Response<Answered> {
    let failed = FromEngine {
        message: Some(from_engine::Message::Failed(Failed { reason: reason as i32, detail })),
    };
    Response::new(Box::pin(tokio_stream::once(Ok(failed))))
}

fn relayed(received: Result<Received, circuit::Error>) -> Option<from_engine::Message> {
    Some(match received {
        Ok(Received::Data(data)) => from_engine::Message::Data(data.to_vec()),
        Ok(Received::Terminal(circuit::Terminal::LocalEcho(echoes))) => {
            from_engine::Message::LocalEcho(echoes)
        }
        Ok(Received::Terminal(circuit::Terminal::Binary(_))) => return None,
        Ok(Received::Reset(reset)) => from_engine::Message::Reset(packet_api::Reset {
            reason: match reset.reason {
                circuit::ResetReason::Remote => packet_api::ResetReason::Remote,
            } as i32,
            detail: reset.detail,
        }),
        Ok(Received::Lost(loss)) => from_engine::Message::Loss(packet_api::Loss {
            reason: match loss.reason {
                circuit::LossReason::Decompression => packet_api::LossReason::Decompression,
                circuit::LossReason::BoundExceeded => packet_api::LossReason::BoundExceeded,
                circuit::LossReason::Interleaved => packet_api::LossReason::Interleaved,
                circuit::LossReason::Reassembly => packet_api::LossReason::Reassembly,
            } as i32,
            detail: loss.detail,
        }),
        Ok(Received::Closed(close)) => from_engine::Message::Close(packet_api::Close {
            reason: match close.reason {
                circuit::Reason::Normal => packet_api::CloseReason::Normal,
                circuit::Reason::RemoteBusy => packet_api::CloseReason::RemoteBusy,
                circuit::Reason::Timeout => packet_api::CloseReason::Timeout,
                circuit::Reason::LinkFailure => packet_api::CloseReason::LinkFailure,
                circuit::Reason::EngineShutdown => packet_api::CloseReason::EngineShutdown,
                circuit::Reason::EngineFailure => packet_api::CloseReason::Unspecified,
            } as i32,
            detail: close.detail,
        }),
        Err(circuit::Error::Disconnected) => from_engine::Message::Close(packet_api::Close {
            reason: packet_api::CloseReason::Normal as i32,
            detail: String::new(),
        }),
    })
}

async fn pump_in<S>(mut requests: S, sender: Sender)
where
    S: Stream<Item = Result<Inbound, Status>> + Unpin,
{
    while let Some(Ok(request)) = requests.next().await {
        match request.message {
            Some(inbound::Message::Data(data)) => {
                if sender.send(Bytes::from(data)).await.is_err() {
                    return;
                }
            }
            Some(inbound::Message::Binary(binary)) => {
                if sender.set_terminal(circuit::Terminal::Binary(binary)).await.is_err() {
                    return;
                }
            }
            Some(inbound::Message::Disconnect(_)) => break,
            Some(inbound::Message::Take(_)) | None => {}
        }
    }
    sender.disconnect();
}

#[tonic::async_trait]
impl Packet for Service {
    async fn listen(
        &self,
        request: Request<ListenRequest>,
    ) -> Result<Response<ListenReply>, Status> {
        let owner = connection_of(&request).map_err(|status| *status)?;
        let request = request.into_inner();
        let backlog = request
            .backlog
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
            .unwrap_or(DEFAULT_BACKLOG);
        let listen = request
            .listen
            .ok_or_else(|| Status::invalid_argument("the listen names no protocol"))?;
        let listener = self.start(owner, listen, backlog).map_err(|status| *status)?;
        Ok(Response::new(ListenReply { listener }))
    }

    async fn hangup(&self, request: Request<CloseRequest>) -> Result<Response<CloseReply>, Status> {
        let owner = connection_of(&request).map_err(|status| *status)?;
        let id = request.into_inner().listener;
        let mut listeners = self.listeners();
        match listeners.get(&id) {
            Some(listener) if listener.owner == owner => {
                listeners.remove(&id);
                Ok(Response::new(CloseReply {}))
            }
            _ => Err(Status::not_found(format!("no such listener: {id}"))),
        }
    }

    type AcceptStream = Answered;

    async fn accept(
        &self,
        request: Request<Streaming<Inbound>>,
    ) -> Result<Response<Answered>, Status> {
        let owner = connection_of(&request).map_err(|status| *status)?;
        let mut requests = request.into_inner();
        let first = requests
            .next()
            .await
            .transpose()?
            .and_then(|m| m.message)
            .ok_or_else(|| Status::invalid_argument("accept sent no Take"))?;
        let inbound::Message::Take(take) = first else {
            return Err(Status::invalid_argument("accept must begin with a Take"));
        };
        let offers = match self.listeners().get(&take.listener) {
            Some(listener) if listener.owner == owner => listener.offers.clone(),
            _ => {
                return Ok(refused(
                    FailureReason::NoSuchListener,
                    format!("no such listener: {}", take.listener),
                ));
            }
        };
        let offer = tokio::select! {
            offer = offers.recv() => {
                offer.map_err(|_| Status::unavailable("listener closed"))?
            }
            over = requests.next() => {
                return Err(match over {
                    Some(Ok(_)) => Status::failed_precondition("nothing may be sent before Established"),
                    Some(Err(status)) => status,
                    None => Status::cancelled("accept given up"),
                });
            }
        };

        let circuit_id = self.admit(Live {
            protocol: offer.protocol,
            remote: offer.remote,
            local: offer.local,
            user: offer.user.clone(),
            opened: jiff::Timestamp::now(),
        });
        let established = Established {
            circuit_id,
            protocol: wire_protocol(offer.protocol) as i32,
            port: None,
            remote: Some(wire_socket(offer.remote)),
            local: Some(wire_socket(offer.local)),
            user: Some(packet_api::Station::from(&offer.user)),
            authenticated: offer.authenticated,
            local_echo: offer.local_echo,
        };
        log::info!(
            "{} circuit {circuit_id} taken: {} from {} on {}",
            offer.protocol,
            offer.user,
            offer.remote,
            offer.local
        );

        let (sender, mut reader) = offer.circuit.split();
        tokio::spawn(pump_in(requests, sender.clone()));
        let (to_client, from_circuit) = mpsc::channel(1);
        let service = self.clone();
        tokio::spawn(async move {
            let first =
                FromEngine { message: Some(from_engine::Message::Established(established)) };
            if to_client.send(Ok(first)).await.is_ok() {
                loop {
                    let Some(message) = relayed(reader.recv().await) else {
                        continue;
                    };
                    let ended = matches!(message, from_engine::Message::Close(_));
                    if to_client.send(Ok(FromEngine { message: Some(message) })).await.is_err() {
                        if !ended {
                            sender.disconnect();
                        }
                        break;
                    }
                    if ended {
                        break;
                    }
                }
            } else {
                sender.disconnect();
            }
            service.circuits().remove(&circuit_id);
        });
        Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(from_circuit))))
    }

    type DialStream = Answered;

    async fn dial(
        &self,
        _request: Request<Streaming<Outbound>>,
    ) -> Result<Response<Answered>, Status> {
        Err(Status::unimplemented(OUTBOUND))
    }

    async fn send_msg(
        &self,
        _request: Request<SendMsgRequest>,
    ) -> Result<Response<SendMsgReply>, Status> {
        Err(Status::unimplemented("usrv sends and receives no datagrams; ukza does"))
    }

    type RecvMsgStream = Pin<Box<dyn Stream<Item = Result<Message, Status>> + Send>>;

    async fn recv_msg(
        &self,
        _request: Request<RecvMsgRequest>,
    ) -> Result<Response<Self::RecvMsgStream>, Status> {
        Err(Status::unimplemented("usrv sends and receives no datagrams; ukza does"))
    }

    async fn ports(&self, _request: Request<PortsRequest>) -> Result<Response<PortsReply>, Status> {
        Ok(Response::new(PortsReply { ports: Vec::new() }))
    }

    type MonitorStream = Pin<Box<dyn Stream<Item = Result<Event, Status>> + Send>>;

    async fn monitor(
        &self,
        _request: Request<MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        Err(Status::unimplemented("usrv hears nothing on the air; ukza does"))
    }

    async fn routes(
        &self,
        _request: Request<RoutesRequest>,
    ) -> Result<Response<RoutesReply>, Status> {
        Err(Status::unimplemented("usrv keeps no routes; ukza does"))
    }

    async fn status(
        &self,
        _request: Request<StatusRequest>,
    ) -> Result<Response<StatusReply>, Status> {
        let listeners = self
            .listeners()
            .iter()
            .map(|(id, listener)| ListenerStatus {
                listener: *id,
                protocol: wire_protocol(listener.protocol) as i32,
                address: Some(wire_socket(listener.address)),
                ports: Vec::new(),
                backlog: u32::try_from(listener.backlog).unwrap_or(u32::MAX),
                pending: u32::try_from(listener.sender.len()).unwrap_or(u32::MAX),
            })
            .collect();
        let circuits = self
            .circuits()
            .iter()
            .map(|(id, live)| CircuitStatus {
                circuit_id: *id,
                protocol: wire_protocol(live.protocol) as i32,
                remote: Some(wire_socket(live.remote)),
                local: Some(wire_socket(live.local)),
                port: None,
                opened_unix_ms: live.opened.as_millisecond(),
                inbound: true,
                user: Some(packet_api::Station::from(&live.user)),
            })
            .collect();
        Ok(Response::new(StatusReply { listeners, circuits }))
    }
}

struct Accepted<IO> {
    io: IO,
    connection: Connection,
    service: Service,
}

impl<IO> tonic::transport::server::Connected for Accepted<IO> {
    type ConnectInfo = Connection;

    fn connect_info(&self) -> Connection {
        self.connection
    }
}

impl<IO> Drop for Accepted<IO> {
    fn drop(&mut self) {
        self.service.connection_lost(self.connection);
    }
}

impl<IO: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Accepted<IO> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<IO: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Accepted<IO> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

pub async fn serve(
    service: Service,
    address: &sessions::Address,
    cancel: CancellationToken,
) -> std::io::Result<JoinHandle<()>> {
    let server =
        tonic::transport::Server::builder().add_service(PacketServer::new(service.clone()));
    let handle = match address {
        sessions::Address::Tcp(addr) => {
            let listener = tokio::net::TcpListener::bind(addr).await?;
            let incoming =
                service.incoming(tokio_stream::wrappers::TcpListenerStream::new(listener));
            let at = *addr;
            tokio::spawn(async move {
                log::info!("serving terminal sessions on {at}");
                if let Err(e) =
                    server.serve_with_incoming_shutdown(incoming, cancel.cancelled_owned()).await
                {
                    log::warn!("the terminal session server stopped: {e}");
                }
            })
        }
        sessions::Address::Unix(path) => {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            let listener = tokio::net::UnixListener::bind(path)?;
            let incoming =
                service.incoming(tokio_stream::wrappers::UnixListenerStream::new(listener));
            let path = path.clone();
            tokio::spawn(async move {
                log::info!("serving terminal sessions on {}", path.display());
                if let Err(e) =
                    server.serve_with_incoming_shutdown(incoming, cancel.cancelled_owned()).await
                {
                    log::warn!("the terminal session server stopped: {e}");
                }
                let _ = std::fs::remove_file(&path);
            })
        }
    };
    Ok(handle)
}
