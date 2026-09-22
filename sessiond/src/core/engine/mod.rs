// SPDX-License-Identifier: MIT

//! The protocol engine, attached.
//!
//! Design: [session-interface](/docs/design/session-interface.md)
//!
//! [`crate::core::transport::Connector`] declares what usrv asks of
//! the protocol engine; [`crate::core::transport::Unattached`] is the
//! answer when there is no engine.  [`Attached`] is the other answer:
//! a client of ukza's `Sessions` service, which opens circuits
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
//! to and from usrv's parsed types, `circuit` moves one circuit's
//! bytes, and nothing outside this module names a `usession` message.

pub(crate) mod address;
mod circuit;

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use usession::sessions_client::SessionsClient;
use usession::{
    Advertisement, Alias, ArngllDatagram, Ax25Datagram, Ax25Listen, CloseListenerRequest,
    Established, HamAddress, Inbound, Inp3Listen, ListenRequest, MonitorRequest, NetromListen,
    Outbound, PortsRequest, RecvMsgRequest, RoseListen, RoutesRequest, SendMsgRequest,
    StatusRequest, Take, event, inbound, listen_request, outbound, send_msg_request,
};

use crate::core::monitor::MonitorFrame;
use crate::core::session::{self, Destinations};
use crate::core::transport::{self, CircuitId, Connector, Datagram, Endpoint, EngineError};
use crate::protocol::transport::{Circuit, Sender};
use crate::types::{arngll, config, netrom, port, station};

/// How long to wait before the first attempt to attach again.
const FIRST_RETRY: Duration = Duration::from_millis(100);

/// The longest wait between attempts to attach.
const LONGEST_RETRY: Duration = Duration::from_secs(30);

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

type Interface = SessionsClient<tonic::transport::Channel>;

/// How many accepts to keep outstanding on each listener.
///
/// More than one, so a caller does not wait for usrv to notice that
/// the last accept was taken; few, because the engine's own backlog
/// is what holds callers and each of these is a stream of its own.
const OUTSTANDING_ACCEPTS: usize = 4;

// ── Where the station answers ────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telnet {
    pub service: String,
    pub address: std::net::SocketAddr,
    pub tls: Option<Tls>,
    pub srp: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tls {
    Files { cert: std::path::PathBuf, key: std::path::PathBuf },
    SelfSigned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ssh {
    pub service: String,
    pub address: std::net::SocketAddr,
    pub host_key: Option<std::path::PathBuf>,
}

/// Where the station answers callers.
///
/// The engine holds a listener for each of these on usrv's behalf.
/// Built from the station's identity and the services it configures,
/// because usrv holds the service configuration and so is the half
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
            destinations.ids().map(|(id, ports)| (id.clone(), ports.clone())).collect();
        ax25.entry(node_id.clone()).or_default();
        let mut netrom: BTreeMap<station::Id, Vec<_>> = BTreeMap::new();
        netrom.entry(netrom_id.unwrap_or(node_id).clone()).or_default();
        for (reaching, alias, quality) in destinations.advertised() {
            netrom.entry(reaching.clone()).or_default().push((alias.clone(), quality));
        }
        Self { ax25, netrom, whatever_else: true, telnet: Vec::new(), ssh: Vec::new() }
    }

    pub fn at(addresses: &[config::services::Address]) -> Self {
        let mut ax25: BTreeMap<station::Id, config::services::Ports> = BTreeMap::new();
        let mut aliases = Vec::new();
        for address in addresses {
            match address {
                config::services::Address::Ax25 { id, ports } => {
                    ax25.insert(id.clone(), ports.clone());
                }
                config::services::Address::Netrom { alias, quality } => {
                    aliases.push((alias.clone(), *quality));
                }
                config::services::Address::Tcp(_) => {}
            }
        }
        let mut netrom = BTreeMap::new();
        match ax25.keys().next() {
            Some(reaching) => {
                netrom.insert(reaching.clone(), aliases);
            }
            None => {
                for (alias, _) in &aliases {
                    log::warn!("address netrom {alias}: no ax25 address for it to advertise");
                }
            }
        }
        Self { ax25, netrom, whatever_else: false, telnet: Vec::new(), ssh: Vec::new() }
    }

    pub fn terminals(config: &station::Config) -> Self {
        let absolute = |path: &std::path::Path| {
            std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
        };
        let station_tls = match &config.tls {
            Some(config::Tls::Pem { cert, key }) => {
                Some(Tls::Files { cert: absolute(cert), key: absolute(key) })
            }
            Some(config::Tls::SelfSigned) => Some(Tls::SelfSigned),
            None => None,
        };
        let srp = config.mail().is_some_and(|mail| mail.srp);
        let telnet_on = |service: &str, binding: &config::services::TcpBinding| Telnet {
            service: service.to_owned(),
            address: binding.addr,
            tls: match &binding.tls {
                Some(own) => {
                    Some(Tls::Files { cert: absolute(&own.cert), key: absolute(&own.key) })
                }
                None => station_tls.clone(),
            },
            srp,
        };
        let services = config.services.as_ref();
        let mut telnet: Vec<Telnet> = services
            .and_then(|s| s.telnet.as_ref())
            .into_iter()
            .flat_map(|t| t.tcp.iter())
            .map(|binding| telnet_on("telnet", binding))
            .collect();
        telnet.extend(
            services
                .into_iter()
                .flat_map(|s| s.spawn.iter())
                .flat_map(|spawn| spawn.address.iter().map(move |address| (&spawn.name, address)))
                .filter_map(|(name, address)| match address {
                    config::services::Address::Tcp(binding) => {
                        Some(telnet_on(name.as_str(), binding))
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
                    None if config.storage.sqlite_data_dir == std::path::Path::new(":memory:") => {
                        None
                    }
                    None => Some(absolute(&config.storage.sqlite_data_dir.join("ssh_host_key"))),
                };
                ssh.tcp
                    .iter()
                    .map(|b| Ssh {
                        service: "ssh".to_owned(),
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
    fn requests(&self, offered: &BTreeMap<port::Num, transport::Port>) -> Vec<ListenRequest> {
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
                            .filter(|name| match transport::numbered(offered, name) {
                                Some(_) => true,
                                None => {
                                    log::warn!("{what}: this engine offers no port named {name:?}");
                                    false
                                }
                            })
                            .cloned()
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
        for telnet in &self.telnet {
            requests.push(ListenRequest {
                listen: Some(listen_request::Listen::Telnet(usession::TelnetListen {
                    address: Some(usession::Socket { address: telnet.address.to_string() }),
                    tls: telnet.tls.as_ref().map(|tls| match tls {
                        Tls::Files { cert, key } => usession::Tls {
                            cert: cert.display().to_string(),
                            key: key.display().to_string(),
                        },
                        Tls::SelfSigned => {
                            usession::Tls { cert: String::new(), key: String::new() }
                        }
                    }),
                    srp: telnet.srp,
                    service: telnet.service.clone(),
                })),
                backlog: None,
            });
        }
        for ssh in &self.ssh {
            requests.push(ListenRequest {
                listen: Some(listen_request::Listen::Ssh(usession::SshListen {
                    address: Some(usession::Socket { address: ssh.address.to_string() }),
                    host_key: ssh
                        .host_key
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_default(),
                    service: ssh.service.clone(),
                })),
                backlog: None,
            });
        }
        requests
    }
}

// ── The attachment ───────────────────────────────────────────────

pub fn dial(address: &config::tnc::Address) -> tonic::transport::Channel {
    match address {
        config::tnc::Address::Tcp(uri) => tonic::transport::Endpoint::from(uri.clone())
            .connect_timeout(CONNECT_TIMEOUT)
            .initial_stream_window_size(WINDOW)
            .connect_lazy(),
        config::tnc::Address::Unix(path) => {
            // The URI names nothing the connector uses; HTTP/2
            // wants an authority all the same.
            let path = path.clone();
            tonic::transport::Endpoint::from_static("http://unix.socket")
                .connect_timeout(CONNECT_TIMEOUT)
                .initial_stream_window_size(WINDOW)
                .connect_with_connector_lazy(tower::service_fn(move |_: tonic::transport::Uri| {
                    let path = path.clone();
                    async move {
                        tokio::net::UnixStream::connect(path)
                            .await
                            .map(hyper_util::rt::TokioIo::new)
                    }
                }))
        }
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
    ports: Arc<RwLock<BTreeMap<port::Num, transport::Port>>>,
    /// Where [`Connector::listen`] hands the router to the task.
    router: watch::Sender<Option<Arc<dyn session::Router>>>,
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
        let sessions = SessionsClient::new(dial(address));
        let ports = Arc::new(RwLock::new(BTreeMap::new()));
        let (router, waiting) = watch::channel(None);
        let detached = CancellationToken::new();
        let feeds = Feeds { monitor, datagrams };
        tokio::spawn(run(
            sessions.clone(),
            listeners,
            feeds,
            ports.clone(),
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
        let mut sessions = self.sessions.clone();
        let mut stream = sessions
            .connect(requests)
            .await
            .map_err(|status| EngineError::Failed(status.message().to_owned()))?
            .into_inner();
        let established = circuit::opened(&mut stream).await?;
        let circuit = Circuit::new(
            Sender::new(tx, closed.clone()),
            Box::new(circuit::Stream::new(stream, closed)),
        );
        let port = address::settled_on(&established);
        let protocol = match address::spoken(&established) {
            Ok(protocol) => protocol,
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
        port: &str,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: Bytes,
    ) -> Result<(), EngineError> {
        let request = SendMsgRequest {
            port: port.to_owned(),
            addressing: Some(send_msg_request::Addressing::Ax25(Ax25Datagram {
                src: Some((&src).into()),
                dst: Some((&dst).into()),
                via: path.iter().map(usession::Station::from).collect(),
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

    async fn send_arngll(
        &self,
        port: &str,
        src: arngll::Address,
        dst: arngll::Address,
        relay: Option<arngll::Address>,
        ack: Option<bool>,
        payload: Bytes,
    ) -> Result<transport::Sent, EngineError> {
        let request = SendMsgRequest {
            port: port.to_owned(),
            addressing: Some(send_msg_request::Addressing::Arngll(ArngllDatagram {
                src: Some(HamAddress { address: src.as_str().to_owned() }),
                dst: Some(HamAddress { address: dst.as_str().to_owned() }),
                relay: relay.map(|relay| HamAddress { address: relay.as_str().to_owned() }),
                direction: usession::Direction::Unspecified as i32,
            })),
            payload: payload.into(),
            ack,
        };
        let reply = self
            .sessions
            .clone()
            .send_msg(request)
            .await
            .map_err(|status| EngineError::Failed(status.message().to_owned()))?;
        transport::Sent::try_from(reply.get_ref()).map_err(|e| EngineError::Failed(e.to_string()))
    }

    fn ports(&self) -> BTreeMap<port::Num, transport::Port> {
        // A poisoned lock means a writer panicked mid-update; the map
        // is still a map, and reporting no ports would be worse.
        self.ports.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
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

    fn listen(&self, router: Arc<dyn session::Router>) {
        // The task outlives every caller, so it is always there to
        // receive this.
        let _ = self.router.send(Some(router));
    }
}

struct Feeds {
    monitor: broadcast::Sender<MonitorFrame>,
    datagrams: broadcast::Sender<Datagram>,
}

/// Hold the attachment to the engine for as long as usrv runs.
///
/// Losing the connection loses the engine's listeners with it, so
/// each attachment starts over rather than resuming: read the ports,
/// then register the listeners and answer what they accept.
async fn run(
    sessions: Interface,
    listeners: Listeners,
    feeds: Feeds,
    ports: Arc<RwLock<BTreeMap<port::Num, transport::Port>>>,
    mut router: watch::Receiver<Option<Arc<dyn session::Router>>>,
    detached: CancellationToken,
) {
    let mut backoff = Backoff::new(FIRST_RETRY, LONGEST_RETRY);
    loop {
        let outcome = tokio::select! {
            () = detached.cancelled() => return,
            outcome = attach(sessions.clone(), &listeners, &feeds, &ports, &mut router) => outcome,
        };
        match outcome {
            Ok(()) => backoff.reset(),
            Err(status) => log::warn!("the protocol engine is out of reach: {}", status.message()),
        }
        tokio::select! {
            () = detached.cancelled() => return,
            () = tokio::time::sleep(backoff.next()) => {}
        }
    }
}

/// One attachment: what usrv does with the engine while it is there.
///
/// Returns when the attachment is over, having closed whatever
/// listeners it opened.  Closing them is what keeps a failure that
/// was only one stream's from leaving listeners behind in an engine
/// that is still there.
async fn attach(
    mut sessions: Interface,
    listeners: &Listeners,
    feeds: &Feeds,
    ports: &RwLock<BTreeMap<port::Num, transport::Port>>,
    router: &mut watch::Receiver<Option<Arc<dyn session::Router>>>,
) -> Result<(), Box<tonic::Status>> {
    let reply = sessions.ports(PortsRequest {}).await.map_err(Box::new)?;
    let offered = address::offered(reply.get_ref());
    log::info!("the protocol engine offers {} port(s)", offered.len());
    let requests = listeners.requests(&offered);
    *ports.write().unwrap_or_else(std::sync::PoisonError::into_inner) = offered;

    let mut watching = JoinSet::new();
    watching.spawn(monitor(sessions.clone(), feeds.monitor.clone()));
    watching.spawn(datagrams(sessions.clone(), feeds.datagrams.clone()));
    watching.spawn(heartbeat(sessions.clone()));

    if requests.is_empty() {
        return Err(watched(&mut watching).await);
    }

    // Nothing may be accepted before there is somewhere to send it.
    let router = tokio::select! {
        router = wanted(router) => match router {
            Some(router) => router,
            None => return Ok(()),
        },
        over = watched(&mut watching) => return Err(over),
    };

    let mut registered = Vec::new();
    let outcome = answer(&mut sessions, requests, &mut watching, &router, &mut registered).await;
    let _ = tokio::time::timeout(CLEANUP_TIMEOUT, async {
        for listener in registered {
            let _ = sessions.close_listener(CloseListenerRequest { listener }).await;
        }
    })
    .await;
    outcome
}

/// Register every listener and answer the circuits they accept.
///
/// Each listener keeps [`OUTSTANDING_ACCEPTS`] accepts waiting on it,
/// and each is replaced as it is taken, so a caller never waits for
/// usrv to come back round.
async fn answer(
    sessions: &mut Interface,
    requests: Vec<ListenRequest>,
    watching: &mut JoinSet<Result<Watch, Box<tonic::Status>>>,
    router: &Arc<dyn session::Router>,
    registered: &mut Vec<u64>,
) -> Result<(), Box<tonic::Status>> {
    let mut accepts = JoinSet::new();
    let mut answering: BTreeMap<u64, String> = BTreeMap::new();
    for request in requests {
        let what = describe(&request);
        let service = answers_for(&request);
        match sessions.listen(request).await {
            Ok(reply) => {
                let listener = reply.into_inner().listener;
                registered.push(listener);
                if let Some(service) = service {
                    answering.insert(listener, service);
                }
                for _ in 0..OUTSTANDING_ACCEPTS {
                    accepts.spawn(take(sessions.clone(), listener));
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
            Err(status) => return Err(Box::new(status)),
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
                Ok(Ok((listener, established, circuit))) => {
                    accepts.spawn(take(sessions.clone(), listener));
                    let service = answering.get(&listener).cloned();
                    arrived(router, &established, circuit, service).await;
                }
                Ok(Err(refused)) => {
                    return Err(Box::new(tonic::Status::unavailable(refused.to_string())));
                }
                // A panic in an accept is a bug, not a lost engine, but
                // the attachment cannot go on a listener short either.
                Err(panicked) => {
                    return Err(Box::new(tonic::Status::internal(panicked.to_string())));
                }
            },
            over = watched(watching) => return Err(over),
        }
    }
}

enum Watch {
    Declined,
    Ended,
}

async fn wanted(
    router: &mut watch::Receiver<Option<Arc<dyn session::Router>>>,
) -> Option<Arc<dyn session::Router>> {
    loop {
        if let Some(router) = router.borrow_and_update().clone() {
            return Some(router);
        }
        router.changed().await.ok()?;
    }
}

async fn watched(watching: &mut JoinSet<Result<Watch, Box<tonic::Status>>>) -> Box<tonic::Status> {
    loop {
        match watching.join_next().await {
            Some(Ok(Ok(Watch::Declined))) => {}
            Some(Ok(Ok(Watch::Ended))) => {
                return Box::new(tonic::Status::unavailable(
                    "the protocol engine stopped reporting",
                ));
            }
            Some(Ok(Err(status))) => return status,
            Some(Err(panicked)) => return Box::new(tonic::Status::internal(panicked.to_string())),
            None => std::future::pending().await,
        }
    }
}

async fn monitor(
    mut sessions: Interface,
    monitor: broadcast::Sender<MonitorFrame>,
) -> Result<Watch, Box<tonic::Status>> {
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
            return Ok(Watch::Declined);
        }
        Err(status) => return Err(Box::new(status)),
    };
    while let Some(event) = events.message().await.map_err(Box::new)? {
        if let Some(event::Event::Frame(frame)) = event.event {
            match MonitorFrame::try_from(&frame) {
                Ok(frame) => {
                    let _ = monitor.send(frame);
                }
                Err(e) => log::warn!("a frame the engine monitored cannot be named: {e}"),
            }
        }
    }
    Ok(Watch::Ended)
}

async fn datagrams(
    mut sessions: Interface,
    datagrams: broadcast::Sender<Datagram>,
) -> Result<Watch, Box<tonic::Status>> {
    let request = RecvMsgRequest { protocols: Vec::new(), ports: Vec::new() };
    let mut messages = match sessions.recv_msg(request).await {
        Ok(reply) => reply.into_inner(),
        Err(status) if status.code() == tonic::Code::Unimplemented => {
            log::warn!("the protocol engine will not hand over datagrams: {}", status.message());
            return Ok(Watch::Declined);
        }
        Err(status) => return Err(Box::new(status)),
    };
    while let Some(received) = messages.message().await.map_err(Box::new)? {
        match Datagram::try_from(&received) {
            Ok(datagram) => {
                let _ = datagrams.send(datagram);
            }
            Err(e) => log::warn!("a datagram the engine received cannot be named: {e}"),
        }
    }
    Ok(Watch::Ended)
}

async fn heartbeat(mut sessions: Interface) -> Result<Watch, Box<tonic::Status>> {
    loop {
        tokio::time::sleep(HEARTBEAT).await;
        sessions.status(StatusRequest {}).await.map_err(Box::new)?;
    }
}

/// Name a listener as an operator would recognize it.
fn answers_for(request: &ListenRequest) -> Option<String> {
    match &request.listen {
        Some(listen_request::Listen::Telnet(telnet)) => Some(telnet.service.clone()),
        Some(listen_request::Listen::Ssh(ssh)) => Some(ssh.service.clone()),
        _ => None,
    }
}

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
fn called(station: &usession::Station) -> String {
    if station.ssid == 0 {
        station.callsign.clone()
    } else {
        format!("{}-{}", station.callsign, station.ssid)
    }
}

/// Take the next circuit a listener answers.
async fn take(
    mut sessions: Interface,
    listener: u64,
) -> Result<(u64, Established, Circuit), EngineError> {
    let (tx, rx) = mpsc::channel(circuit::QUEUE);
    let closed = CancellationToken::new();
    let first = Inbound { message: Some(inbound::Message::Take(Take { listener })) };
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
    Ok((listener, established, circuit))
}

/// Hand an accepted circuit to the router.
///
/// A circuit usrv cannot name is ended rather than answered: the
/// caller gets a disconnect instead of a session that has nobody to
/// address.
async fn arrived(
    router: &Arc<dyn session::Router>,
    established: &Established,
    circuit: Circuit,
    service: Option<String>,
) {
    match session::Info::try_from(established) {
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

/// The wait before attaching again, doubling until it is long enough.
struct Backoff {
    /// The wait the next attempt takes.
    current: Duration,
    /// The wait a fresh attachment starts from.
    first: Duration,
    /// The longest wait, however many attempts have failed.
    longest: Duration,
}

impl Backoff {
    fn new(first: Duration, longest: Duration) -> Self {
        Self { current: first, first, longest }
    }

    /// The wait to take now, doubling it for next time.
    fn next(&mut self) -> Duration {
        let wait = self.current;
        self.current = self.current.saturating_mul(2).min(self.longest);
        wait
    }

    /// Start over, an attachment having succeeded.
    fn reset(&mut self) {
        self.current = self.first;
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod backoff_tests {
    use super::*;

    #[test]
    fn the_wait_doubles_until_it_reaches_its_longest() {
        let mut backoff = Backoff::new(Duration::from_millis(100), Duration::from_millis(400));
        assert_eq!(backoff.next(), Duration::from_millis(100));
        assert_eq!(backoff.next(), Duration::from_millis(200));
        assert_eq!(backoff.next(), Duration::from_millis(400));
        assert_eq!(backoff.next(), Duration::from_millis(400));
    }

    #[test]
    fn an_attachment_that_succeeded_starts_the_wait_over() {
        let mut backoff = Backoff::new(Duration::from_millis(100), Duration::from_millis(400));
        backoff.next();
        backoff.next();
        backoff.reset();
        assert_eq!(backoff.next(), Duration::from_millis(100));
    }
}
