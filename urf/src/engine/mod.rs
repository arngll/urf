// SPDX-License-Identifier: ISC

//! The protocol engine, attached.
//!
//! Design: [session-interface](/docs/sessiond/design/session-interface.md)
//!
//! [`crate::transport::Connector`] declares what urf asks of
//! the protocol engine; [`crate::transport::Unattached`] is the
//! answer when there is no engine.  [`Attached`] is the other answer:
//! a client of packetd's `Sessions` service, which opens circuits
//! outbound, sends datagrams, reports the engine's ports, and — once
//! [`Connector::listen`] hands it a router — registers listeners and
//! answers the circuits they accept.
//!
//! One task holds the attachment and [`Attached`] is its handle.  The
//! task exists because losing the connection to the engine destroys
//! the listeners it was holding, so recovery is not a retry of one
//! call but starting the whole attachment again.
//!
//! The wire messages stay at this boundary: `address` converts them
//! to and from urf's parsed types, `circuit` moves one circuit's
//! bytes, and nothing outside this module names a `packet_api` message.

pub(crate) mod address;
mod circuit;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use packet_api::packet_client::PacketClient;
use packet_api::{
    Advertisement, Alias, Ax25Datagram, Ax25Listen, CloseRequest, Established, Inbound, Inp3Listen,
    ListenRequest, MonitorRequest, NetromListen, Outbound, PortsRequest, RecvMsgRequest,
    RoseListen, RoutesRequest, SendMsgRequest, StatusRequest, Take, event, inbound, listen_request,
    outbound, send_msg_request,
};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::circuit::{Circuit, Sender};
use crate::config;
use crate::monitor::MonitorFrame;
use crate::retry::Backoff;
use crate::session::Destinations;
use crate::sync::RwLock;
use crate::transport::{self, CircuitId, Connector, Datagram, Endpoint, EngineError};
use crate::types::{netrom, port, station};

/// How long to wait before the first attempt to attach again.
const FIRST_RETRY: Duration = Duration::from_millis(100);

/// The longest wait between attempts to attach.
const LONGEST_RETRY: Duration = Duration::from_secs(30);

fn retrying() -> Backoff {
    Backoff::doubling(FIRST_RETRY, LONGEST_RETRY)
}

/// How long to wait for the engine to answer a new connection.
///
/// An engine whose host drops packets rather than refusing them
/// otherwise stalls the attachment for as long as the kernel takes to
/// give up, which is minutes: exactly the case the backoff exists
/// for.  This bounds only the connection, never a circuit.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to spend closing the listeners an attachment opened.
///
/// Closing them is worth doing when the engine is still there and
/// pointless when it is not, and there is no telling which from here,
/// so it is bounded rather than skipped.
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);

/// How often to ask an engine that answers nothing whether it is
/// still there.
///
/// Only used when no listener registered: with listeners there are
/// accepts outstanding, and losing the connection ends them.
const HEARTBEAT: Duration = Duration::from_secs(30);

const WINDOW: u32 = 16 * 1024;

type Interface = PacketClient<tonic::transport::Channel>;

/// How many accepts to keep outstanding on each listener.
///
/// More than one, so a caller does not wait for urf to notice that
/// the last accept was taken; few, because the engine's own backlog
/// is what holds callers and each of these is a stream of its own.
const OUTSTANDING_ACCEPTS: usize = 4;

// ── Where the station answers ────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Telnet {
    pub service: config::services::Name,
    pub address: std::net::SocketAddr,
    pub tls: Option<Tls>,
    pub srp: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tls {
    Files { cert: std::path::PathBuf, key: std::path::PathBuf },
    SelfSigned,
}

impl Tls {
    fn presented(tls: &config::services::Tls, station: Option<&Self>) -> Option<Self> {
        match tls {
            config::services::Tls::Own(own) => {
                Some(Self::Files { cert: absolute(&own.cert), key: absolute(&own.key) })
            }
            config::services::Tls::Station => station.cloned(),
        }
    }
}

fn absolute(path: &std::path::Path) -> std::path::PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ssh {
    pub service: config::services::Name,
    pub address: std::net::SocketAddr,
    pub host_key: Option<std::path::PathBuf>,
}

/// Where the station answers callers.
///
/// The engine holds a listener for each of these on urf's behalf.
/// Built from the station's identity and the services it configures,
/// because urf holds the service configuration and so is the half
/// that says what to listen for.
#[derive(Debug, Clone, Default)]
pub struct Listeners {
    /// The callsigns to answer on over AX.25.
    ax25: BTreeMap<station::Id, config::services::Ports>,
    /// Where to answer NET/ROM circuits: each callsign with the
    /// aliases advertised as reaching it.
    netrom: BTreeMap<station::Id, Vec<(netrom::Alias, netrom::routing::Quality)>>,
    /// Whether to answer whatever is dialled over ROSE, which no
    /// service addresses.
    whatever_else: bool,
    telnet: Vec<Telnet>,
    ssh: Vec<Ssh>,
}

/// A listener to ask the engine for, and the service that answers
/// what it accepts.
#[derive(Debug, Clone, PartialEq)]
struct Wanted {
    request: ListenRequest,
    service: Option<config::services::Name>,
}

fn advertisements(advertise: &[(netrom::Alias, netrom::routing::Quality)]) -> Vec<Advertisement> {
    advertise
        .iter()
        .map(|(alias, quality)| Advertisement {
            alias: Some(Alias { alias: alias.as_str().to_owned() }),
            quality: u32::from(quality.get()),
        })
        .collect()
}

impl Listeners {
    /// Where a station with this identity and these destinations
    /// answers callers.
    ///
    /// The node's own callsign is always among them: a callsign no
    /// service claims reaches the node, so the station must answer
    /// its own.  `netrom_id` is the callsign NET/ROM circuits are
    /// addressed to, which is the node's own unless configured
    /// otherwise.
    pub fn new(
        node_id: &station::Id,
        netrom_id: Option<&station::Id>,
        destinations: &Destinations,
    ) -> Self {
        let mut ax25: BTreeMap<station::Id, config::services::Ports> =
            destinations.ids().map(|(id, ports)| (*id, ports.clone())).collect();
        ax25.entry(*node_id).or_default();
        let mut netrom: BTreeMap<station::Id, Vec<_>> = BTreeMap::new();
        netrom.entry(*netrom_id.unwrap_or(node_id)).or_default();
        for (reaching, alias, quality) in destinations.advertised() {
            netrom.entry(*reaching).or_default().push((*alias, quality));
        }
        Self { ax25, netrom, whatever_else: true, telnet: Vec::new(), ssh: Vec::new() }
    }

    pub fn at(addresses: &[config::services::Address]) -> Self {
        let mut ax25: BTreeMap<station::Id, config::services::Ports> = BTreeMap::new();
        let mut aliases = Vec::new();
        for address in addresses {
            match address {
                config::services::Address::Ax25 { id, ports } => {
                    ax25.insert(*id, ports.clone());
                }
                config::services::Address::Netrom { alias, quality } => {
                    aliases.push((*alias, *quality));
                }
                config::services::Address::Tcp(_) => {}
            }
        }
        let mut netrom = BTreeMap::new();
        match ax25.keys().next() {
            Some(reaching) => {
                netrom.insert(*reaching, aliases);
            }
            None => {
                for (alias, _) in &aliases {
                    log::warn!("address netrom {alias}: no ax25 address for it to advertise");
                }
            }
        }
        Self { ax25, netrom, whatever_else: false, telnet: Vec::new(), ssh: Vec::new() }
    }

    pub fn terminals(config: &crate::config::Config) -> Self {
        let station_tls = match &config.tls {
            Some(config::Tls::Pem { cert, key }) => {
                Some(Tls::Files { cert: absolute(cert), key: absolute(key) })
            }
            Some(config::Tls::SelfSigned) => Some(Tls::SelfSigned),
            None => None,
        };
        let srp = config.mail().is_some_and(|mail| mail.srp);
        let telnet_on = |service: config::services::Name,
                         binding: &config::services::TcpBinding| Telnet {
            service,
            address: binding.addr,
            tls: binding.tls.as_ref().and_then(|tls| Tls::presented(tls, station_tls.as_ref())),
            srp,
        };
        let services = config.services.as_ref();
        let mut telnet: Vec<Telnet> = services
            .and_then(|s| s.telnet.as_ref())
            .into_iter()
            .flat_map(|t| t.tcp.iter())
            .map(|binding| telnet_on(config::services::Name::given("telnet"), binding))
            .collect();
        telnet.extend(
            services
                .into_iter()
                .flat_map(|s| s.spawn.iter())
                .flat_map(|spawn| spawn.address.iter().map(move |address| (&spawn.name, address)))
                .filter_map(|(name, address)| match address {
                    config::services::Address::Tcp(binding) => {
                        Some(telnet_on(name.clone(), binding))
                    }
                    config::services::Address::Ax25 { .. }
                    | config::services::Address::Netrom { .. } => None,
                }),
        );
        let ssh = services
            .and_then(|s| s.ssh.as_ref())
            .map(|ssh| {
                let host_key = match &ssh.host_key {
                    Some(path) => Some(absolute(path)),
                    None if config.storage.in_memory() => None,
                    None => Some(absolute(&config.storage.sqlite_data_dir.join("ssh_host_key"))),
                };
                ssh.tcp
                    .iter()
                    .map(|b| Ssh {
                        service: config::services::Name::given("ssh"),
                        address: b.addr,
                        host_key: host_key.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self { ax25: BTreeMap::new(), netrom: BTreeMap::new(), whatever_else: false, telnet, ssh }
    }

    /// The listeners to ask the engine for, in a settled order.
    ///
    /// An AX.25 listener names the ports its service answers on, and
    /// none when it answers on whichever of the engine's ports a caller
    /// arrives on.  No listener names a backlog, so the engine's own is
    /// what holds callers.
    fn requests(&self, offered: &BTreeMap<port::Num, transport::Port>) -> Vec<Wanted> {
        let mut requests: Vec<ListenRequest> = self
            .ax25
            .iter()
            .filter_map(|(id, ports)| {
                let ports = match ports {
                    config::services::Ports::Every => Vec::new(),
                    config::services::Ports::Only(only) => {
                        let what = format!("address ax25 {id}");
                        let named: Vec<String> = only
                            .iter()
                            .filter(|name| {
                                if transport::numbered(offered, name).is_some() {
                                    true
                                } else {
                                    log::warn!("{what}: this engine offers no port named {name:?}");
                                    false
                                }
                            })
                            .map(ToString::to_string)
                            .collect();
                        if named.is_empty() {
                            log::warn!("{what}: no port to answer on");
                            return None;
                        }
                        named
                    }
                };
                Some(ListenRequest {
                    listen: Some(listen_request::Listen::Ax25(Ax25Listen {
                        station: Some(id.into()),
                        ports,
                    })),
                    backlog: None,
                })
            })
            .collect();
        for (station, advertise) in &self.netrom {
            let station = Some(station.into());
            requests.push(ListenRequest {
                listen: Some(listen_request::Listen::Netrom(NetromListen {
                    station: station.clone(),
                    advertise: advertisements(advertise),
                })),
                backlog: None,
            });
            requests.push(ListenRequest {
                listen: Some(listen_request::Listen::Inp3(Inp3Listen {
                    station,
                    advertise: advertisements(advertise),
                })),
                backlog: None,
            });
        }
        if self.whatever_else {
            requests.push(ListenRequest {
                listen: Some(listen_request::Listen::Rose(RoseListen { address: None })),
                backlog: None,
            });
        }
        let mut requests: Vec<Wanted> =
            requests.into_iter().map(|request| Wanted { request, service: None }).collect();
        for telnet in &self.telnet {
            let request = ListenRequest {
                listen: Some(listen_request::Listen::Telnet(packet_api::TelnetListen {
                    address: Some(packet_api::Socket { address: telnet.address.to_string() }),
                    tls: telnet.tls.as_ref().map(|tls| match tls {
                        Tls::Files { cert, key } => packet_api::Tls {
                            cert: cert.display().to_string(),
                            key: key.display().to_string(),
                        },
                        Tls::SelfSigned => {
                            packet_api::Tls { cert: String::new(), key: String::new() }
                        }
                    }),
                    srp: telnet.srp,
                    service: telnet.service.to_string(),
                })),
                backlog: None,
            };
            requests.push(Wanted { request, service: Some(telnet.service.clone()) });
        }
        for ssh in &self.ssh {
            let request = ListenRequest {
                listen: Some(listen_request::Listen::Ssh(packet_api::SshListen {
                    address: Some(packet_api::Socket { address: ssh.address.to_string() }),
                    host_key: ssh
                        .host_key
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_default(),
                    service: ssh.service.to_string(),
                })),
                backlog: None,
            };
            requests.push(Wanted { request, service: Some(ssh.service.clone()) });
        }
        requests
    }
}

// ── The attachment ───────────────────────────────────────────────

pub fn dial(address: &config::tnc::Address) -> tonic::transport::Channel {
    match address {
        config::tnc::Address::Tcp { scheme, authority } => {
            tonic::transport::Endpoint::from(config::tnc::Address::tcp_uri(scheme, authority))
                .connect_timeout(CONNECT_TIMEOUT)
                .initial_stream_window_size(WINDOW)
                .connect_lazy()
        }
        config::tnc::Address::Unix(path) => crate::dial::unix_lazy(
            crate::dial::unix_endpoint()
                .connect_timeout(CONNECT_TIMEOUT)
                .initial_stream_window_size(WINDOW),
            path.clone(),
        ),
    }
}

/// The protocol engine, reached over the session interface.
///
/// Build one with [`Attached::attach`]; it is the handle to the task
/// that holds the attachment.
pub struct Attached {
    /// The engine's session interface.
    sessions: Interface,
    /// What the last `Ports` call returned.
    ports: Arc<Ports>,
    /// Where [`Connector::listen`] hands the router to the task.
    router: watch::Sender<Option<Arc<dyn transport::Router>>>,
    /// Ends the task when this handle is dropped.
    _detached: tokio_util::sync::DropGuard,
}

impl Attached {
    /// Attach to the engine serving the session interface at `address`.
    ///
    /// `address` is a gRPC endpoint URI, `http://host:port`.  The
    /// channel is lazy and the attachment is a task, so this succeeds
    /// while the engine is still starting and keeps trying if it goes
    /// away.  Dropping the handle ends the attachment.
    pub fn attach(
        address: &config::tnc::Address,
        listeners: Listeners,
        monitor: broadcast::Sender<MonitorFrame>,
        datagrams: broadcast::Sender<Datagram>,
    ) -> Self {
        let sessions = PacketClient::new(dial(address));
        let ports = Arc::new(Ports::default());
        let (router, waiting) = watch::channel(None);
        let detached = CancellationToken::new();
        let feeds = Feeds { monitor, datagrams };
        tokio::spawn(run(
            sessions.clone(),
            listeners,
            feeds,
            ports.clone(),
            router.clone(),
            waiting,
            detached.clone(),
        ));
        Self { sessions, ports, router, _detached: detached.drop_guard() }
    }

    /// Open a circuit and hand back its stream.
    async fn open(&self, first: Outbound) -> Result<transport::Established, EngineError> {
        let (tx, rx) = mpsc::channel(circuit::QUEUE);
        let closed = CancellationToken::new();
        let requests = circuit::requests(first, rx, closed.clone());
        let mut stream = self
            .sessions
            .clone()
            .dial(requests)
            .await
            .map_err(|status| EngineError::Failed(status.message().to_owned()))?
            .into_inner();
        let established = circuit::opened(&mut stream).await?;
        let circuit = Circuit::new(
            Sender::new(tx, closed.clone()),
            Box::new(circuit::Stream::new(stream, closed)),
        );
        let named = address::settled_on(&established)
            .and_then(|port| address::spoken(&established).map(|protocol| (port, protocol)));
        let (port, protocol) = match named {
            Ok(named) => named,
            Err(e) => {
                circuit.disconnect();
                return Err(EngineError::Failed(e.to_string()));
            }
        };
        Ok(transport::Established {
            id: CircuitId(established.circuit_id),
            protocol,
            port,
            circuit,
        })
    }
}

#[async_trait::async_trait]
impl Connector for Attached {
    async fn connect(&self, endpoint: Endpoint) -> Result<transport::Established, EngineError> {
        let first = Outbound { message: Some(outbound::Message::Endpoint((&endpoint).into())) };
        match self.open(first).await {
            Ok(established) => Ok(established),
            Err(e) => {
                log::info!("call to {endpoint} failed: {e}");
                Err(e)
            }
        }
    }

    async fn send_ui(
        &self,
        port: &port::Name,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: Bytes,
    ) -> Result<(), EngineError> {
        let request = SendMsgRequest {
            port: port.to_string(),
            addressing: Some(send_msg_request::Addressing::Ax25(Ax25Datagram {
                src: Some((&src).into()),
                dst: Some((&dst).into()),
                via: path.iter().map(packet_api::Station::from).collect(),
                pid: None,
            })),
            payload: payload.into(),
            ack: None,
        };
        self.sessions
            .clone()
            .send_msg(request)
            .await
            .map(|_| ())
            .map_err(|status| EngineError::Failed(status.message().to_owned()))
    }

    fn ports(&self) -> BTreeMap<port::Num, transport::Port> {
        self.ports.offered()
    }

    async fn routes(&self) -> Result<netrom::routing::Tables, EngineError> {
        self.sessions
            .clone()
            .routes(RoutesRequest {})
            .await
            .map(|reply| address::tables(reply.get_ref()))
            .map_err(|status| EngineError::Failed(status.message().to_owned()))
    }

    async fn status(&self) -> Result<transport::Status, EngineError> {
        self.sessions
            .clone()
            .status(StatusRequest {})
            .await
            .map(|reply| address::status(reply.get_ref()))
            .map_err(|status| EngineError::Failed(status.message().to_owned()))
    }

    fn listen(&self, router: Arc<dyn transport::Router>) {
        // The task outlives every caller, so it is always there to
        // receive this.
        let _ = self.router.send(Some(router));
    }
}

#[derive(Default)]
struct Ports(RwLock<BTreeMap<port::Num, transport::Port>>);

impl Ports {
    fn offer(&self, offered: BTreeMap<port::Num, transport::Port>) {
        *self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner) = offered;
    }

    fn offered(&self) -> BTreeMap<port::Num, transport::Port> {
        // A poisoned lock means a writer panicked mid-update; the map
        // is still a map, and reporting no ports would be worse.
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

struct Feeds {
    monitor: broadcast::Sender<MonitorFrame>,
    datagrams: broadcast::Sender<Datagram>,
}

/// Hold the attachment to the engine for as long as urf runs.
///
/// Losing the connection loses the engine's listeners with it, so
/// each attachment starts over rather than resuming: read the ports,
/// then register the listeners and answer what they accept.
async fn run(
    sessions: Interface,
    listeners: Listeners,
    feeds: Feeds,
    ports: Arc<Ports>,
    _held: watch::Sender<Option<Arc<dyn transport::Router>>>,
    mut router: watch::Receiver<Option<Arc<dyn transport::Router>>>,
    detached: CancellationToken,
) {
    let mut backoff = retrying();
    detached
        .run_until_cancelled(async {
            loop {
                let status =
                    attach(sessions.clone(), &listeners, &feeds, &ports, &mut router, &mut backoff)
                        .await;
                log::warn!("the protocol engine is out of reach: {}", status.message());
                tokio::time::sleep(backoff.wait()).await;
            }
        })
        .await;
}

/// One attachment: what urf does with the engine while it is there.
///
/// Returns when the attachment is over, having closed whatever
/// listeners it opened.  Closing them is what keeps a failure that
/// was only one stream's from leaving listeners behind in an engine
/// that is still there.
async fn attach(
    mut sessions: Interface,
    listeners: &Listeners,
    feeds: &Feeds,
    ports: &Ports,
    router: &mut watch::Receiver<Option<Arc<dyn transport::Router>>>,
    backoff: &mut Backoff,
) -> Box<tonic::Status> {
    let reply = match sessions.ports(PortsRequest {}).await {
        Ok(reply) => reply,
        Err(status) => return Box::new(status),
    };
    backoff.reset();
    let offered = address::offered(reply.get_ref());
    log::info!("the protocol engine offers {} port(s)", offered.len());
    let requests = listeners.requests(&offered);
    ports.offer(offered);

    let mut watching = JoinSet::new();
    watching.spawn(monitor(sessions.clone(), feeds.monitor.clone()));
    watching.spawn(datagrams(sessions.clone(), feeds.datagrams.clone()));
    watching.spawn(heartbeat(sessions.clone()));

    if requests.is_empty() {
        return watched(&mut watching).await;
    }

    // Nothing may be accepted before there is somewhere to send it.
    let router = tokio::select! {
        router = wanted(router) => router,
        over = watched(&mut watching) => return over,
    };

    let mut registered = Vec::new();
    let outcome = answer(&mut sessions, requests, &mut watching, &router, &mut registered).await;
    let _ = tokio::time::timeout(CLEANUP_TIMEOUT, hang_up(&mut sessions, registered)).await;
    outcome
}

async fn hang_up(sessions: &mut Interface, registered: Vec<u64>) {
    for listener in registered {
        let _ = sessions.hangup(CloseRequest { listener }).await;
    }
}

/// Register every listener and answer the circuits they accept.
///
/// Each listener keeps [`OUTSTANDING_ACCEPTS`] accepts waiting on it,
/// and each is replaced as it is taken, so a caller never waits for
/// urf to come back round.
async fn answer(
    sessions: &mut Interface,
    requests: Vec<Wanted>,
    watching: &mut JoinSet<Result<(), Box<tonic::Status>>>,
    router: &Arc<dyn transport::Router>,
    registered: &mut Vec<u64>,
) -> Box<tonic::Status> {
    let mut accepts = JoinSet::new();
    let mut answering: BTreeMap<u64, config::services::Name> = BTreeMap::new();
    let mut waits: BTreeMap<u64, Backoff> = BTreeMap::new();
    for Wanted { request, service } in requests {
        let what = describe(&request);
        match sessions.listen(request).await {
            Ok(reply) => {
                let listener = reply.into_inner().listener;
                registered.push(listener);
                if let Some(service) = service {
                    answering.insert(listener, service);
                }
                for _ in 0..OUTSTANDING_ACCEPTS {
                    accepts.spawn(take(sessions.clone(), listener, Duration::ZERO));
                }
            }
            // The engine declining one listener is not the attachment
            // failing.  It speaks what it speaks; the station
            // registers the rest and says plainly what went
            // unanswered, rather than abandoning the engine over a
            // protocol it never claimed to have.
            Err(status)
                if matches!(
                    status.code(),
                    tonic::Code::Unimplemented | tonic::Code::InvalidArgument
                ) =>
            {
                log::warn!("the protocol engine will not listen for {what}: {}", status.message());
            }
            Err(status) => return Box::new(status),
        }
    }
    log::info!("the protocol engine holds {} listener(s) for this station", registered.len());

    if registered.is_empty() {
        // Nothing to answer, but the attachment is still worth
        // holding: outbound calls go through it, and the ports it
        // reported are still the ports.
        log::warn!("the protocol engine answers none of this station's callsigns");
    }

    loop {
        tokio::select! {
            Some(joined) = accepts.join_next(), if !accepts.is_empty() => match joined {
                Ok((listener, Ok((established, circuit)))) => {
                    waits.entry(listener).or_insert_with(retrying).reset();
                    accepts.spawn(take(sessions.clone(), listener, Duration::ZERO));
                    let service = answering.get(&listener).cloned();
                    arrived(router, &established, circuit, service).await;
                }
                Ok((listener, Err(refused))) => {
                    let wait = waits.entry(listener).or_insert_with(retrying).wait();
                    if let Err(gone) = take_again(sessions, listener, &refused, wait, &mut accepts).await {
                        return gone;
                    }
                }
                // A panic in an accept is a bug, not a lost engine, but
                // the attachment cannot go on a listener short either.
                Err(panicked) => {
                    return Box::new(tonic::Status::internal(panicked.to_string()));
                }
            },
            over = watched(watching) => return over,
        }
    }
}

type Accepting = JoinSet<(u64, Result<(Established, Circuit), EngineError>)>;

async fn take_again(
    sessions: &mut Interface,
    listener: u64,
    refused: &EngineError,
    wait: Duration,
    accepts: &mut Accepting,
) -> Result<(), Box<tonic::Status>> {
    present(sessions).await?;
    log::warn!("the protocol engine refused an accept on listener {listener}: {refused}");
    accepts.spawn(take(sessions.clone(), listener, wait));
    Ok(())
}

async fn present(sessions: &mut Interface) -> Result<(), Box<tonic::Status>> {
    sessions.status(StatusRequest {}).await.map(drop).map_err(Box::new)
}

async fn wanted(
    router: &mut watch::Receiver<Option<Arc<dyn transport::Router>>>,
) -> Arc<dyn transport::Router> {
    loop {
        let current = router.borrow_and_update().clone();
        if let Some(router) = current {
            return router;
        }
        let _ = router.changed().await;
    }
}

async fn watched(watching: &mut JoinSet<Result<(), Box<tonic::Status>>>) -> Box<tonic::Status> {
    loop {
        match watching.join_next().await {
            Some(Ok(Ok(()))) => {}
            Some(Ok(Err(status))) => return status,
            Some(Err(panicked)) => return Box::new(tonic::Status::internal(panicked.to_string())),
            None => std::future::pending().await,
        }
    }
}

async fn monitor(
    mut sessions: Interface,
    monitor: broadcast::Sender<MonitorFrame>,
) -> Result<(), Box<tonic::Status>> {
    let mut wait = retrying();
    while let Fed::Ended = monitored(&mut sessions, &monitor, &mut wait).await {
        present(&mut sessions).await?;
        tokio::time::sleep(wait.wait()).await;
    }
    Ok(())
}

enum Fed {
    Declined,
    Ended,
}

async fn monitored(
    sessions: &mut Interface,
    monitor: &broadcast::Sender<MonitorFrame>,
    wait: &mut Backoff,
) -> Fed {
    let request = MonitorRequest {
        heard: false,
        frames: true,
        ports: Vec::new(),
        protocols: Vec::new(),
        stations: Vec::new(),
    };
    let mut events = match sessions.monitor(request).await {
        Ok(reply) => reply.into_inner(),
        Err(status) if status.code() == tonic::Code::Unimplemented => {
            log::warn!("the protocol engine will not be monitored: {}", status.message());
            return Fed::Declined;
        }
        Err(status) => {
            log::warn!("the protocol engine's monitor failed: {}", status.message());
            return Fed::Ended;
        }
    };
    wait.reset();
    while let Ok(Some(event)) = events.message().await {
        if let Some(event::Event::Frame(frame)) = event.event {
            match MonitorFrame::try_from(&frame) {
                Ok(frame) => {
                    let _ = monitor.send(frame);
                }
                Err(e) => log::warn!("a frame the engine monitored cannot be named: {e}"),
            }
        }
    }
    Fed::Ended
}

async fn datagrams(
    mut sessions: Interface,
    datagrams: broadcast::Sender<Datagram>,
) -> Result<(), Box<tonic::Status>> {
    let mut wait = retrying();
    while let Fed::Ended = received(&mut sessions, &datagrams, &mut wait).await {
        present(&mut sessions).await?;
        tokio::time::sleep(wait.wait()).await;
    }
    Ok(())
}

async fn received(
    sessions: &mut Interface,
    datagrams: &broadcast::Sender<Datagram>,
    wait: &mut Backoff,
) -> Fed {
    let request = RecvMsgRequest { protocols: Vec::new(), ports: Vec::new() };
    let mut messages = match sessions.recv_msg(request).await {
        Ok(reply) => reply.into_inner(),
        Err(status) if status.code() == tonic::Code::Unimplemented => {
            log::warn!("the protocol engine will not hand over datagrams: {}", status.message());
            return Fed::Declined;
        }
        Err(status) => {
            log::warn!("the protocol engine's datagram feed failed: {}", status.message());
            return Fed::Ended;
        }
    };
    wait.reset();
    while let Ok(Some(received)) = messages.message().await {
        match Datagram::try_from(&received) {
            Ok(datagram) => {
                let _ = datagrams.send(datagram);
            }
            Err(e) => log::warn!("a datagram the engine received cannot be named: {e}"),
        }
    }
    Fed::Ended
}

async fn heartbeat(mut sessions: Interface) -> Result<(), Box<tonic::Status>> {
    loop {
        tokio::time::sleep(HEARTBEAT).await;
        present(&mut sessions).await?;
    }
}

/// Name a listener as an operator would recognize it.
fn describe(request: &ListenRequest) -> String {
    match &request.listen {
        Some(listen_request::Listen::Ax25(ax25)) => match &ax25.station {
            Some(station) => format!("AX.25 on {}", called(station)),
            None => "AX.25 on anything".to_owned(),
        },
        Some(listen_request::Listen::Netrom(netrom)) => match &netrom.station {
            Some(station) => format!("NET/ROM on {}", called(station)),
            None => "NET/ROM on anything".to_owned(),
        },
        Some(listen_request::Listen::Inp3(inp3)) => match &inp3.station {
            Some(station) => format!("INP3 on {}", called(station)),
            None => "INP3 on anything".to_owned(),
        },
        Some(listen_request::Listen::Rose(rose)) => match &rose.address {
            Some(number) => format!("ROSE on {}", number.address),
            None => "ROSE on anything".to_owned(),
        },
        Some(listen_request::Listen::Telnet(telnet)) => match &telnet.address {
            Some(socket) => format!("telnet on {}", socket.address),
            None => "telnet on nothing".to_owned(),
        },
        Some(listen_request::Listen::Ssh(ssh)) => match &ssh.address {
            Some(socket) => format!("SSH on {}", socket.address),
            None => "SSH on nothing".to_owned(),
        },
        None => "nothing".to_owned(),
    }
}

/// A station as it would be written down.
fn called(station: &packet_api::Station) -> String {
    station::Id::try_from(station).map_or_else(|_| station.callsign.clone(), |id| id.to_string())
}

/// Take the next circuit a listener answers.
async fn take(
    sessions: Interface,
    listener: u64,
    after: Duration,
) -> (u64, Result<(Established, Circuit), EngineError>) {
    tokio::time::sleep(after).await;
    (listener, taken(sessions, listener).await)
}

async fn taken(
    mut sessions: Interface,
    listener: u64,
) -> Result<(Established, Circuit), EngineError> {
    let (tx, rx) = mpsc::channel(circuit::QUEUE);
    let closed = CancellationToken::new();
    let first = Inbound {
        message: Some(inbound::Message::Take(Take {
            listener,
            paclen: None,
            report_outstanding: false,
        })),
    };
    let mut stream = sessions
        .accept(circuit::requests(first, rx, closed.clone()))
        .await
        .map_err(|status| EngineError::Failed(status.message().to_owned()))?
        .into_inner();
    let established = circuit::opened(&mut stream).await?;
    let circuit = Circuit::new(
        Sender::new(tx, closed.clone()),
        Box::new(circuit::Stream::new(stream, closed)),
    );
    Ok((established, circuit))
}

/// Hand an accepted circuit to the router.
///
/// A circuit urf cannot name is ended rather than answered: the
/// caller gets a disconnect instead of a session that has nobody to
/// address.
async fn arrived(
    router: &Arc<dyn transport::Router>,
    established: &Established,
    circuit: Circuit,
    service: Option<config::services::Name>,
) {
    match transport::Info::try_from(established) {
        Ok(mut info) => {
            info.service = service;
            log::info!("{} called {}", info.remote, info.local);
            router.route(info, circuit).await;
        }
        Err(e) => {
            log::warn!("a circuit the engine accepted cannot be answered: {e}");
            circuit.disconnect();
        }
    }
}

#[cfg(all(test, urf_loom))]
mod loom_models;

#[cfg(test)]
mod tests;
