// SPDX-License-Identifier: MIT

//! Design: [session-interface](/docs/design/session-interface.md),
//! [session-daemon](/docs/design/session-daemon.md)

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::{Stream, StreamExt};
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status, Streaming};
use usession::sessions_server::{Sessions, SessionsServer};
use usession::{
    CircuitStatus, CloseListenerReply, CloseListenerRequest, Established, Event, Failed,
    FailureReason, FromEngine, Inbound, ListenReply, ListenRequest, ListenerStatus, Message,
    MonitorRequest, Outbound, PortsReply, PortsRequest, RecvMsgRequest, RoutesReply, RoutesRequest,
    SendMsgReply, SendMsgRequest, Socket, StatusReply, StatusRequest, from_engine, inbound,
    listen_request,
};

use crate::apps::auth::AuthService;
use crate::core::transport::Protocol;
use crate::protocol::transport::{Adapter, ChannelAdapter, Received};
use crate::types::config::sessions;
use crate::types::station;

mod ssh;
mod telnet;

#[cfg(test)]
mod tests;

const DEFAULT_BACKLOG: usize = 16;
const CIRCUIT_QUEUE: usize = 32;
const RADIO: &str = "usrv speaks telnet and SSH; the radio protocols are ukza's to serve";
const OUTBOUND: &str = "usrv answers callers; outbound circuits are ukza's to open";

enum Terminal {
    Telnet(usession::TelnetListen),
    Ssh(usession::SshListen),
}

struct Offer {
    protocol: Protocol,
    remote: SocketAddr,
    local: SocketAddr,
    user: station::Id,
    authenticated: bool,
    circuit: ChannelAdapter,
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
    sender: mpsc::Sender<Offer>,
    offers: Arc<tokio::sync::Mutex<mpsc::Receiver<Offer>>>,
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
    opened_unix_ms: i64,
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
    ) -> Result<u64, Refused> {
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

        let (sender, receiver) = mpsc::channel(backlog);
        let stop = CancellationToken::new();
        let auth = self.inner.auth.clone();
        match terminal {
            Terminal::Telnet(telnet) => {
                let tls = match telnet.tls {
                    None => None,
                    Some(tls) if tls.cert.is_empty() && tls.key.is_empty() => {
                        let hostname =
                            auth.node_id().map_or("localhost".to_owned(), |id| id.to_string());
                        Some(crate::apps::tls::generate_self_signed(&hostname).map_err(|e| {
                            Status::failed_precondition(format!("TLS for {address}: {e}"))
                        })?)
                    }
                    Some(tls) => Some(
                        crate::apps::tls::load_from_pem(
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

        let id = self.inner.next_listener.fetch_add(1, Ordering::Relaxed);
        log::info!("{service} is listening for {protocol} on {address} (listener {id})");
        self.listeners().insert(
            id,
            Listener {
                owner,
                protocol,
                address,
                backlog,
                sender,
                offers: Arc::new(tokio::sync::Mutex::new(receiver)),
                stop,
            },
        );
        Ok(id)
    }
}

fn wire_protocol(protocol: Protocol) -> usession::Protocol {
    match protocol {
        Protocol::Ax25 => usession::Protocol::Ax25,
        Protocol::Netrom => usession::Protocol::Netrom,
        Protocol::Inp3 => usession::Protocol::Inp3,
        Protocol::Rose => usession::Protocol::Rose,
        Protocol::Telnet => usession::Protocol::Telnet,
        Protocol::Ssh => usession::Protocol::Ssh,
        Protocol::Sftp => usession::Protocol::Sftp,
    }
}

fn wire_socket(address: SocketAddr) -> usession::Address {
    usession::Address {
        address: Some(usession::address::Address::Socket(Socket { address: address.to_string() })),
    }
}

struct Refused(Box<Status>);

impl From<Status> for Refused {
    fn from(status: Status) -> Self {
        Self(Box::new(status))
    }
}

fn connection_of<T>(request: &Request<T>) -> Result<Connection, Refused> {
    request
        .extensions()
        .get::<Connection>()
        .copied()
        .ok_or_else(|| Status::internal("a request from no connection").into())
}

fn now_unix_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

type Circuit = Pin<Box<dyn Stream<Item = Result<FromEngine, Status>> + Send>>;

fn refused(reason: FailureReason, detail: String) -> Response<Circuit> {
    let failed = FromEngine {
        message: Some(from_engine::Message::Failed(Failed { reason: reason as i32, detail })),
    };
    Response::new(Box::pin(tokio_stream::once(Ok(failed))))
}

async fn pump_in(mut requests: Streaming<Inbound>, circuit: Arc<ChannelAdapter>) {
    while let Some(Ok(request)) = requests.next().await {
        match request.message {
            Some(inbound::Message::Data(data)) => {
                if circuit.send(Bytes::from(data)).await.is_err() {
                    return;
                }
            }
            Some(inbound::Message::Disconnect(_)) => break,
            Some(inbound::Message::Take(_)) | None => {}
        }
    }
    circuit.disconnect();
}

#[tonic::async_trait]
impl Sessions for Service {
    async fn listen(
        &self,
        request: Request<ListenRequest>,
    ) -> Result<Response<ListenReply>, Status> {
        let owner = connection_of(&request).map_err(|refused| *refused.0)?;
        let request = request.into_inner();
        let backlog = request
            .backlog
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
            .unwrap_or(DEFAULT_BACKLOG);
        let listen = request
            .listen
            .ok_or_else(|| Status::invalid_argument("the listen names no protocol"))?;
        let listener = self.start(owner, listen, backlog).map_err(|refused| *refused.0)?;
        Ok(Response::new(ListenReply { listener }))
    }

    async fn close_listener(
        &self,
        request: Request<CloseListenerRequest>,
    ) -> Result<Response<CloseListenerReply>, Status> {
        let owner = connection_of(&request).map_err(|refused| *refused.0)?;
        let id = request.into_inner().listener;
        let mut listeners = self.listeners();
        match listeners.get(&id) {
            Some(listener) if listener.owner == owner => {
                listeners.remove(&id);
                Ok(Response::new(CloseListenerReply {}))
            }
            _ => Err(Status::not_found(format!("no such listener: {id}"))),
        }
    }

    type AcceptStream = Circuit;

    async fn accept(
        &self,
        request: Request<Streaming<Inbound>>,
    ) -> Result<Response<Circuit>, Status> {
        let owner = connection_of(&request).map_err(|refused| *refused.0)?;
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
            offer = async { offers.lock().await.recv().await } => {
                offer.ok_or_else(|| Status::unavailable("listener closed"))?
            }
            over = requests.next() => {
                return Err(match over {
                    Some(Ok(_)) => Status::failed_precondition("nothing may be sent before Established"),
                    Some(Err(status)) => status,
                    None => Status::cancelled("accept given up"),
                });
            }
        };

        let circuit_id = self.inner.next_circuit.fetch_add(1, Ordering::Relaxed);
        let established = Established {
            circuit_id,
            protocol: wire_protocol(offer.protocol) as i32,
            port: None,
            remote: Some(wire_socket(offer.remote)),
            local: Some(wire_socket(offer.local)),
            user: Some(usession::Station::from(&offer.user)),
            authenticated: offer.authenticated,
        };
        log::info!(
            "{} circuit {circuit_id} taken: {} from {} on {}",
            offer.protocol,
            offer.user,
            offer.remote,
            offer.local
        );
        self.circuits().insert(
            circuit_id,
            Live {
                protocol: offer.protocol,
                remote: offer.remote,
                local: offer.local,
                user: offer.user,
                opened_unix_ms: now_unix_ms(),
            },
        );

        let circuit = Arc::new(offer.circuit);
        tokio::spawn(pump_in(requests, circuit.clone()));
        let (to_client, from_circuit) = mpsc::channel(1);
        let service = self.clone();
        tokio::spawn(async move {
            let first =
                FromEngine { message: Some(from_engine::Message::Established(established)) };
            if to_client.send(Ok(first)).await.is_ok() {
                loop {
                    let message = match circuit.recv().await {
                        Ok(Received::Data(data)) => from_engine::Message::Data(data.to_vec()),
                        Ok(Received::Reset(_)) => continue,
                        Ok(Received::Closed(_)) | Err(_) => {
                            let close = usession::Close {
                                reason: usession::CloseReason::Normal as i32,
                                detail: String::new(),
                            };
                            let _ = to_client
                                .send(Ok(FromEngine {
                                    message: Some(from_engine::Message::Close(close)),
                                }))
                                .await;
                            break;
                        }
                    };
                    if to_client.send(Ok(FromEngine { message: Some(message) })).await.is_err() {
                        circuit.disconnect();
                        break;
                    }
                }
            } else {
                circuit.disconnect();
            }
            service.circuits().remove(&circuit_id);
        });
        Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(from_circuit))))
    }

    type ConnectStream = Circuit;

    async fn connect(
        &self,
        _request: Request<Streaming<Outbound>>,
    ) -> Result<Response<Circuit>, Status> {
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
                pending: u32::try_from(listener.backlog - listener.sender.capacity())
                    .unwrap_or(u32::MAX),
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
                opened_unix_ms: live.opened_unix_ms,
                inbound: true,
                user: Some(usession::Station::from(&live.user)),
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
        tonic::transport::Server::builder().add_service(SessionsServer::new(service.clone()));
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
