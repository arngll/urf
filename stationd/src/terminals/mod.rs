// SPDX-License-Identifier: ISC

//! Design: [terminal-interface](/docs/stationd/design/terminal-interface.md),
//! [session-daemon](/docs/stationd/design/session-daemon.md)

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use terminal_api::v1::terminal_server::{Terminal, TerminalServer};
use terminal_api::v1::{
    self, AttachUp, CallsRequest, CloseReply, CloseRequest, ListenReply, ListenRequest, Offered,
    SessionEvent, attach_up, session_event,
};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::{Stream, StreamExt};
use tokio_util::sync::CancellationToken;
use tonic::{Request, Response, Status, Streaming};

use urf::auth::AuthService;
use urf::circuit::{self, Circuit, Received, Sender};
use urf::listen::Connection;
use urf::terminal::wire::{self, Backlog};
use urf::terminal::{Listen, Tls};
use urf::types::station;

use crate::sync::{AtomicU64, Mutex, MutexGuard};
use descriptor::{Keys, Kind};

mod descriptor;
mod ssh;
mod status;
mod telnet;

#[cfg(all(test, stationd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;

const CIRCUIT_QUEUE: usize = 32;
const WINDOW: u32 = 16 * 1024;
const KEEPALIVE: Duration = Duration::from_secs(20);
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    Shell,
    Sftp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Login {
    Telnet { authenticated: bool, local_echo: bool },
    Ssh(Channel),
}

impl Login {
    fn named(self) -> &'static str {
        match self {
            Self::Telnet { .. } => "telnet",
            Self::Ssh(Channel::Shell) => "SSH",
            Self::Ssh(Channel::Sftp) => "SFTP",
        }
    }
}

impl From<Login> for v1::offered::Protocol {
    fn from(caller: Login) -> Self {
        match caller {
            Login::Telnet { authenticated, local_echo } => {
                Self::Telnet(v1::TelnetCaller { authenticated, local_echo })
            }
            Login::Ssh(channel) => Self::Ssh(v1::SshCaller {
                channel: match channel {
                    Channel::Shell => v1::ssh_caller::Channel::Shell,
                    Channel::Sftp => v1::ssh_caller::Channel::Sftp,
                } as i32,
            }),
        }
    }
}

struct Offer {
    login: Login,
    remote: SocketAddr,
    local: SocketAddr,
    user: station::Id,
    circuit: Circuit,
}

#[derive(Clone)]
pub struct Service {
    inner: Arc<Inner>,
}

struct Inner {
    auth: AuthService,
    keys: Keys,
    listeners: Mutex<HashMap<u64, Listener>>,
    sessions: Mutex<HashMap<u64, Waiting>>,
    next_listener: AtomicU64,
    next_session: AtomicU64,
}

struct Listener {
    owner: Connection,
    address: SocketAddr,
    sender: async_channel::Sender<Offer>,
    offers: async_channel::Receiver<Offer>,
    stop: CancellationToken,
    calls: CancellationToken,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.cancel();
        self.refuse_waiting();
    }
}

impl Listener {
    fn refuse_waiting(&self) {
        self.sender.close();
        while self.offers.try_recv().is_ok() {}
    }
}

struct Waiting {
    owner: Connection,
    circuit: Circuit,
}

trait Owned {
    fn owner(&self) -> Connection;
}

impl Owned for Listener {
    fn owner(&self) -> Connection {
        self.owner
    }
}

impl Owned for Waiting {
    fn owner(&self) -> Connection {
        self.owner
    }
}

fn release<T: Owned>(objects: &mut HashMap<u64, T>, connection: Connection) {
    objects.retain(|_, object| object.owner() != connection);
}

fn protocol_of(listen: &Listen) -> &'static str {
    match listen {
        Listen::Telnet { .. } => "Telnet",
        Listen::Ssh { .. } => "SSH",
    }
}

impl Service {
    pub fn new(auth: AuthService) -> Self {
        Self {
            inner: Arc::new(Inner {
                auth,
                keys: Keys::random(),
                listeners: Mutex::new(HashMap::new()),
                sessions: Mutex::new(HashMap::new()),
                next_listener: AtomicU64::new(1),
                next_session: AtomicU64::new(1),
            }),
        }
    }

    fn listeners(&self) -> MutexGuard<'_, HashMap<u64, Listener>> {
        self.inner.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<u64, Waiting>> {
        self.inner.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn connection_lost(&self, connection: Connection) {
        release(&mut self.listeners(), connection);
        release(&mut self.sessions(), connection);
    }

    fn incoming<IO, S>(
        &self,
        listener: S,
    ) -> impl Stream<Item = std::io::Result<Accepted<IO>>> + Send + 'static
    where
        S: Stream<Item = std::io::Result<IO>> + Send + 'static,
        IO: tonic::transport::server::Connected<ConnectInfo = Connection> + Send + 'static,
    {
        let service = self.clone();
        listener.map(move |accepted| {
            accepted.map(|io| Accepted {
                connection: io.connect_info(),
                io,
                service: service.clone(),
            })
        })
    }

    fn tls(
        &self,
        tls: Option<&Tls>,
        address: SocketAddr,
    ) -> Result<Option<urf::tls::TlsState>, Status> {
        let presented = match tls {
            None => return Ok(None),
            Some(Tls::SelfSigned) => {
                urf::tls::generate_self_signed(&self.inner.auth.node_id().to_string())
            }
            Some(Tls::Files { cert, key }) => urf::tls::load_from_pem(cert, key),
        };
        presented.map(Some).map_err(|e| status::cannot_serve(format!("TLS for {address}: {e}")))
    }

    fn start(
        &self,
        owner: Connection,
        listen: &Listen,
        backlog: Backlog,
    ) -> Result<(u64, SocketAddr), Status> {
        let address = match listen {
            Listen::Telnet { address, .. } | Listen::Ssh { address, .. } => *address,
        };
        if self.listeners().values().any(|l| l.address == address) {
            return Err(status::in_use(address));
        }
        let bound = std::net::TcpListener::bind(address)
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
            .and_then(tokio::net::TcpListener::from_std)
            .map_err(|e| status::cannot_serve(format!("cannot listen on {address}: {e}")))?;
        let address = bound.local_addr().unwrap_or(address);

        let (sender, receiver) = async_channel::bounded(backlog.get());
        let stop = CancellationToken::new();
        let auth = self.inner.auth.clone();
        match listen {
            Listen::Telnet { tls, srp, .. } => {
                let tls = self.tls(tls.as_ref(), address)?;
                telnet::run(bound, address, tls, *srp, auth, sender.clone(), stop.clone());
            }
            Listen::Ssh { host_key, .. } => {
                let key = ssh::host_key(host_key.as_deref())
                    .map_err(|e| status::cannot_serve(format!("SSH on {address}: {e}")))?;
                ssh::run(bound, address, key, auth, sender.clone(), stop.clone());
            }
        }

        let number = self.register(Listener {
            owner,
            address,
            sender,
            offers: receiver,
            stop,
            calls: CancellationToken::new(),
        });
        log::info!(
            "{} is listening for {} on {address} (listener {number})",
            listen.service(),
            protocol_of(listen)
        );
        Ok((number, address))
    }

    fn register(&self, listener: Listener) -> u64 {
        let number = self.inner.next_listener.fetch_add(1, Ordering::Relaxed);
        self.listeners().insert(number, listener);
        number
    }

    fn wait(&self, waiting: Waiting) -> u64 {
        let number = self.inner.next_session.fetch_add(1, Ordering::Relaxed);
        self.sessions().insert(number, waiting);
        number
    }

    fn offered(&self, owner: Connection, offer: Offer) -> Offered {
        let Offer { login: caller, remote, local, user, circuit } = offer;
        let number = self.wait(Waiting { owner, circuit });
        log::info!("{} session {number} offered: {user} from {remote} on {local}", caller.named());
        Offered {
            session: Some(v1::Session {
                descriptor: self.inner.keys.issue(Kind::Session, owner, number),
            }),
            number,
            remote: Some(wire::socket_address(remote)),
            local: Some(wire::socket_address(local)),
            user: user.callsign().to_string(),
            protocol: Some(caller.into()),
        }
    }

    fn read(
        &self,
        kind: Kind,
        owner: Connection,
        descriptor: Option<&[u8]>,
    ) -> Result<u64, Status> {
        descriptor
            .and_then(|descriptor| self.inner.keys.read(kind, owner, descriptor))
            .ok_or_else(status::unknown)
    }

    fn take(
        &self,
        owner: Connection,
        session: Option<&v1::Session>,
    ) -> Result<(u64, Circuit), Status> {
        let number = self.read(Kind::Session, owner, session.map(|s| s.descriptor.as_slice()))?;
        let waiting = self.sessions().remove(&number).ok_or_else(status::not_waiting)?;
        Ok((number, waiting.circuit))
    }
}

fn connection_of<T>(request: &Request<T>) -> Result<Connection, Status> {
    urf::listen::connection_of(request)
}

async fn offer_calls(
    service: Service,
    owner: Connection,
    offers: async_channel::Receiver<Offer>,
    replaced: CancellationToken,
    to_client: mpsc::Sender<Result<Offered, Status>>,
) {
    loop {
        let permit = tokio::select! {
            biased;
            () = replaced.cancelled() => break,
            permit = to_client.reserve() => match permit {
                Ok(permit) => permit,
                Err(_) => return,
            },
        };
        let offer = tokio::select! {
            biased;
            () = replaced.cancelled() => break,
            () = to_client.closed() => return,
            offer = offers.recv() => match offer {
                Ok(offer) => offer,
                Err(_) => return,
            },
        };
        permit.send(Ok(service.offered(owner, offer)));
    }
    let _ = to_client.send(Err(status::replaced())).await;
}

async fn pump_in<S>(mut requests: S, sender: Sender, ours: CancellationToken)
where
    S: Stream<Item = Result<AttachUp, Status>> + Unpin,
{
    while let Some(Ok(request)) = requests.next().await {
        match request.message {
            Some(attach_up::Message::Disconnect(_)) => {
                ours.cancel();
                break;
            }
            Some(message) => {
                if deliver(&sender, message).await.is_err() {
                    return;
                }
            }
            None => {}
        }
    }
    sender.disconnect();
}

async fn deliver(sender: &Sender, message: attach_up::Message) -> Result<(), circuit::Error> {
    match message {
        attach_up::Message::Data(data) => sender.send(data.into()).await,
        attach_up::Message::Binary(binary) => {
            sender.set_terminal(circuit::Terminal::Binary(binary)).await
        }
        attach_up::Message::Attach(_) | attach_up::Message::Disconnect(_) => Ok(()),
    }
}

fn event(event: session_event::Event) -> Result<SessionEvent, Status> {
    Ok(SessionEvent { event: Some(event) })
}

fn closed(
    ours: &CancellationToken,
    received: Result<Received, circuit::Error>,
) -> v1::closed::Reason {
    match received {
        _ if ours.is_cancelled() => v1::closed::Reason::Disconnected,
        Ok(Received::Closed(circuit::Close { reason: circuit::Reason::LinkFailure, .. })) => {
            v1::closed::Reason::Broken
        }
        Ok(_) => v1::closed::Reason::HungUp,
        Err(circuit::Error::Disconnected) => v1::closed::Reason::Disconnected,
    }
}

fn relayed(received: &Result<Received, circuit::Error>) -> Option<Option<session_event::Event>> {
    match received {
        Ok(Received::Data(data)) => Some(Some(session_event::Event::Data(data.to_vec()))),
        Ok(Received::Terminal(circuit::Terminal::LocalEcho(echoes))) => {
            Some(Some(session_event::Event::LocalEcho(*echoes)))
        }
        Ok(
            Received::Terminal(circuit::Terminal::Binary(_))
            | Received::Reset(_)
            | Received::Lost(_),
        ) => Some(None),
        Ok(Received::Closed(_)) | Err(_) => None,
    }
}

async fn pump_out(
    mut reader: Box<dyn circuit::Reader>,
    sender: Sender,
    ours: CancellationToken,
    to_client: mpsc::Sender<Result<SessionEvent, Status>>,
) {
    if to_client.send(event(session_event::Event::Attached(v1::Attached {}))).await.is_err() {
        sender.disconnect();
        return;
    }
    loop {
        let received = reader.recv().await;
        let next = match relayed(&received) {
            Some(Some(next)) => next,
            Some(None) => continue,
            None => {
                let reason = closed(&ours, received) as i32;
                let _ = to_client
                    .send(event(session_event::Event::Closed(v1::Closed { reason })))
                    .await;
                return;
            }
        };
        if to_client.send(event(next)).await.is_err() {
            sender.disconnect();
            return;
        }
    }
}

type Offers = Pin<Box<dyn Stream<Item = Result<Offered, Status>> + Send>>;
type Events = Pin<Box<dyn Stream<Item = Result<SessionEvent, Status>> + Send>>;

#[tonic::async_trait]
impl Terminal for Service {
    async fn listen(
        &self,
        request: Request<ListenRequest>,
    ) -> Result<Response<ListenReply>, Status> {
        let owner = connection_of(&request)?;
        let wire::Request { listen, backlog } =
            wire::Request::try_from(request.get_ref()).map_err(|why| status::malformed(&why))?;
        let (number, bound) = self.start(owner, &listen, backlog)?;
        Ok(Response::new(ListenReply {
            listener: Some(v1::Listener {
                descriptor: self.inner.keys.issue(Kind::Listener, owner, number),
            }),
            number,
            bound: Some(wire::socket_address(bound)),
            backlog: backlog.into(),
        }))
    }

    type CallsStream = Offers;

    async fn calls(&self, request: Request<CallsRequest>) -> Result<Response<Offers>, Status> {
        let owner = connection_of(&request)?;
        let descriptor = request.get_ref().listener.as_ref().map(|l| l.descriptor.as_slice());
        let number = self.read(Kind::Listener, owner, descriptor)?;
        let taken = self.listeners().get_mut(&number).map(|listener| {
            listener.calls.cancel();
            listener.calls = CancellationToken::new();
            (listener.offers.clone(), listener.calls.clone())
        });
        let Some((offers, replaced)) = taken else {
            return Ok(Response::new(Box::pin(tokio_stream::empty())));
        };
        let (to_client, from_listener) = mpsc::channel(1);
        tokio::spawn(offer_calls(self.clone(), owner, offers, replaced, to_client));
        Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(from_listener))))
    }

    async fn close(&self, request: Request<CloseRequest>) -> Result<Response<CloseReply>, Status> {
        let owner = connection_of(&request)?;
        let descriptor = request.get_ref().listener.as_ref().map(|l| l.descriptor.as_slice());
        let number = self.read(Kind::Listener, owner, descriptor)?;
        if self.listeners().remove(&number).is_some() {
            log::info!("listener {number} closed");
        }
        Ok(Response::new(CloseReply {}))
    }

    type AttachStream = Events;

    async fn attach(
        &self,
        request: Request<Streaming<AttachUp>>,
    ) -> Result<Response<Events>, Status> {
        let owner = connection_of(&request)?;
        let mut requests = request.into_inner();
        let Some(AttachUp { message: Some(attach_up::Message::Attach(attach)) }) =
            requests.message().await?
        else {
            return Err(status::not_attached_first());
        };
        let (number, circuit) = self.take(owner, attach.session.as_ref())?;
        log::info!("session {number} attached");
        let (sender, reader) = circuit.split();
        let ours = CancellationToken::new();
        tokio::spawn(pump_in(requests, sender.clone(), ours.clone()));
        let (to_client, from_session) = mpsc::channel(1);
        tokio::spawn(pump_out(reader, sender, ours, to_client));
        Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(from_session))))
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
    address: &urf::listen::Listen,
    cancel: CancellationToken,
) -> std::io::Result<JoinHandle<()>> {
    let server = tonic::transport::Server::builder()
        .initial_stream_window_size(Some(WINDOW))
        .http2_keepalive_interval(Some(KEEPALIVE))
        .http2_keepalive_timeout(Some(KEEPALIVE_TIMEOUT))
        .add_service(TerminalServer::new(service.clone()));
    let listen = address.clone();
    let bound = urf::listen::bind(&listen).await?;
    let incoming = service.incoming(bound.incoming());
    let handle = tokio::spawn(async move {
        log::info!("serving terminal sessions on {listen}");
        if let Err(e) =
            server.serve_with_incoming_shutdown(incoming, cancel.cancelled_owned()).await
        {
            log::warn!("the terminal session server stopped: {e}");
        }
        if let urf::listen::Listen::Unix(path) = &listen {
            let _ = std::fs::remove_file(path);
        }
    });
    Ok(handle)
}
