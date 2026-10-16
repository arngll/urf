// SPDX-License-Identifier: ISC

//! Design: [packet-api](/docs/packetd/design/packet-api.md)

mod circuit;
mod wire;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{Mutex, broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::config;
use crate::monitor::MonitorFrame;
use crate::packet;
use crate::retry::Backoff;
use crate::session::Destinations;
use crate::sync::RwLock;
use crate::transport::{self, CircuitId, Endpoint};
use crate::types::{netrom, port, station};

const FIRST_RETRY: Duration = Duration::from_millis(100);
const LONGEST_RETRY: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const KEEPALIVE: Duration = Duration::from_secs(20);
const WINDOW: u32 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("no packetd configured")]
    NotConfigured,
    #[error("{0}")]
    Failed(String),
    #[error(transparent)]
    NotEstablished(packet::NotEstablished),
}

pub struct Protocol(Inner, Option<crate::station::call::Calls>);

enum Inner {
    NotConfigured,
    Attached(Attached),
    #[cfg(any(test, feature = "test-util"))]
    Scripted(Scripted),
}

impl Protocol {
    pub fn none() -> Self {
        Self(Inner::NotConfigured, None)
    }

    pub fn attach(
        address: &config::tnc::Address,
        listeners: Listeners,
        identity: Option<packet::Identity>,
        monitor: broadcast::Sender<MonitorFrame>,
    ) -> Self {
        Self(Inner::Attached(Attached::attach(address, listeners, identity, monitor)), None)
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn double(scripted: Scripted) -> Self {
        Self(Inner::Scripted(scripted), None)
    }

    pub fn calling_through(self, calls: crate::station::call::Calls) -> Self {
        Self(self.0, Some(calls))
    }

    pub async fn connect(
        &self,
        endpoint: Endpoint,
    ) -> Result<transport::Established, ProtocolError> {
        if let Some(calls) = &self.1 {
            return calls
                .connect(endpoint)
                .await
                .map(|placed| placed.established)
                .map_err(|e| ProtocolError::Failed(e.to_string()));
        }
        match &self.0 {
            Inner::NotConfigured => {
                log::debug!("call to {endpoint} refused: no packetd configured");
                Err(ProtocolError::NotConfigured)
            }
            Inner::Attached(attached) => attached.connect(endpoint).await,
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(scripted) => scripted.connect(endpoint).await,
        }
    }

    pub async fn send_ui(
        &self,
        port: &port::Name,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: Bytes,
    ) -> Result<(), ProtocolError> {
        match &self.0 {
            Inner::NotConfigured => {
                log::debug!("UI frame to {dst} dropped: no packetd configured");
                Err(ProtocolError::NotConfigured)
            }
            Inner::Attached(attached) => attached.send_ui(port, src, dst, path, payload).await,
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(scripted) => scripted.send_ui(SentUi {
                port: port.clone(),
                src,
                dst,
                path: path.to_vec(),
                payload,
            }),
        }
    }

    pub fn ports(&self) -> BTreeMap<port::Num, transport::Port> {
        match &self.0 {
            Inner::NotConfigured => BTreeMap::new(),
            Inner::Attached(attached) => attached.ports.offered(),
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(scripted) => scripted.ports.clone(),
        }
    }

    pub async fn routes(&self) -> Result<netrom::routing::Tables, ProtocolError> {
        match &self.0 {
            Inner::NotConfigured => Err(ProtocolError::NotConfigured),
            Inner::Attached(attached) => {
                let reply = attached.handle()?.route_stat().await.map_err(failed)?;
                Ok(wire::tables(&reply))
            }
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(scripted) => {
                scripted.routes.clone().ok_or(ProtocolError::NotConfigured)
            }
        }
    }

    pub async fn status(&self) -> Result<transport::Status, ProtocolError> {
        match &self.0 {
            Inner::NotConfigured => Err(ProtocolError::NotConfigured),
            Inner::Attached(attached) => {
                let reply = attached.handle()?.objects().await.map_err(failed)?;
                Ok(wire::status(&reply))
            }
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(scripted) => {
                scripted.status.clone().ok_or(ProtocolError::NotConfigured)
            }
        }
    }

    pub fn listen(&self, router: Arc<dyn transport::Router>) {
        if let Inner::Attached(attached) = &self.0 {
            let _ = attached.router.send(Some(router));
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
pub type Dial = Box<
    dyn Fn(
            Endpoint,
        ) -> futures_util::future::BoxFuture<
            'static,
            Result<transport::Established, ProtocolError>,
        > + Send
        + Sync,
>;

#[cfg(any(test, feature = "test-util"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentUi {
    pub port: port::Name,
    pub src: station::Id,
    pub dst: station::Id,
    pub path: Vec<station::Id>,
    pub payload: Bytes,
}

#[cfg(any(test, feature = "test-util"))]
#[derive(Default)]
pub struct Scripted {
    pub ports: BTreeMap<port::Num, transport::Port>,
    pub dial: Option<Dial>,
    pub ui: Option<tokio::sync::mpsc::UnboundedSender<SentUi>>,
    pub routes: Option<netrom::routing::Tables>,
    pub status: Option<transport::Status>,
}

#[cfg(any(test, feature = "test-util"))]
impl Scripted {
    pub fn answering(
        calls: tokio::sync::mpsc::Sender<(Endpoint, crate::circuit::Circuit)>,
    ) -> Self {
        let dial: Dial = Box::new(move |endpoint| {
            let calls = calls.clone();
            Box::pin(async move {
                let (near, far) = crate::circuit::pair(16);
                let (protocol, port) = match &endpoint {
                    Endpoint::Ax25 { port, .. } => (transport::Protocol::Ax25, port.clone()),
                    Endpoint::Netrom { .. } => (transport::Protocol::Netrom, None),
                    Endpoint::Rose { .. } => (transport::Protocol::Rose, None),
                };
                calls.send((endpoint, far)).await.map_err(failed)?;
                Ok(transport::Established { id: CircuitId(1), protocol, port, circuit: near })
            })
        });
        Self { dial: Some(dial), ..Self::default() }
    }

    async fn connect(&self, endpoint: Endpoint) -> Result<transport::Established, ProtocolError> {
        match &self.dial {
            Some(dial) => dial(endpoint).await,
            None => Err(ProtocolError::NotConfigured),
        }
    }

    fn send_ui(&self, sent: SentUi) -> Result<(), ProtocolError> {
        let ui = self.ui.as_ref().ok_or(ProtocolError::NotConfigured)?;
        let _ = ui.send(sent);
        Ok(())
    }
}

fn retrying() -> Backoff {
    Backoff::doubling(FIRST_RETRY, LONGEST_RETRY)
}

#[derive(Debug, Clone, Default)]
pub struct Listeners {
    ax25: BTreeMap<station::Id, config::services::Ports>,
    netrom: BTreeMap<station::Id, Vec<(netrom::Alias, netrom::routing::Quality)>>,
    whatever_else: bool,
}

impl Listeners {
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
        Self { ax25, netrom, whatever_else: true }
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
        Self { ax25, netrom, whatever_else: false }
    }

    fn requests(&self, offered: &BTreeMap<port::Num, transport::Port>) -> Vec<packet::Listen> {
        let mut requests: Vec<packet::Listen> = self
            .ax25
            .iter()
            .filter_map(|(id, ports)| {
                let ports = answering_ports(id, ports, offered)?;
                Some(packet::Listen::Ax25 { address: Some(*id), ports })
            })
            .collect();
        requests.extend(self.netrom.iter().map(|(id, advertise)| packet::Listen::Netrom {
            address: Some(*id),
            advertise: advertise.iter().map(|(alias, quality)| (*alias, quality.get())).collect(),
        }));
        if self.whatever_else {
            requests.push(packet::Listen::Rose { address: None, callsign: None });
        }
        requests
    }
}

fn answering_ports(
    id: &station::Id,
    ports: &config::services::Ports,
    offered: &BTreeMap<port::Num, transport::Port>,
) -> Option<Vec<port::Name>> {
    let config::services::Ports::Only(only) = ports else {
        return Some(Vec::new());
    };
    let named: Vec<port::Name> = only
        .iter()
        .filter(|name| {
            let known = transport::numbered(offered, name).is_some();
            if !known {
                log::warn!("address ax25 {id}: packetd offers no port named {name:?}");
            }
            known
        })
        .cloned()
        .collect();
    if named.is_empty() {
        log::warn!("address ax25 {id}: no port to answer on");
        return None;
    }
    Some(named)
}

pub fn dial(address: &config::tnc::Address) -> tonic::transport::Channel {
    match address {
        config::tnc::Address::Tcp { scheme, authority } => {
            tonic::transport::Endpoint::from(config::tnc::Address::tcp_uri(scheme, authority))
                .connect_timeout(CONNECT_TIMEOUT)
                .initial_stream_window_size(WINDOW)
                .http2_keep_alive_interval(KEEPALIVE)
                .connect_lazy()
        }
        config::tnc::Address::Unix(path) => crate::dial::unix_lazy(
            crate::dial::unix_endpoint()
                .connect_timeout(CONNECT_TIMEOUT)
                .initial_stream_window_size(WINDOW)
                .http2_keep_alive_interval(KEEPALIVE),
            path.clone(),
        ),
    }
}

type Binds = Mutex<BTreeMap<(port::Name, station::Id), packet::Bind>>;

struct Attached {
    handle: watch::Receiver<Option<packet::Handle>>,
    ports: Arc<Ports>,
    binds: Binds,
    router: watch::Sender<Option<Arc<dyn transport::Router>>>,
    _detached: tokio_util::sync::DropGuard,
}

impl Attached {
    fn attach(
        address: &config::tnc::Address,
        listeners: Listeners,
        identity: Option<packet::Identity>,
        monitor: broadcast::Sender<MonitorFrame>,
    ) -> Self {
        let channel = dial(address);
        let ports = Arc::new(Ports::default());
        let (router, waiting) = watch::channel(None);
        let (registered, handle) = watch::channel(None);
        let detached = CancellationToken::new();
        let attaching =
            Attaching { channel, listeners, identity, monitor, ports: ports.clone(), registered };
        let run = detached.clone();
        tokio::spawn(async move { run.run_until_cancelled(attaching.run(waiting)).await });
        Self { handle, ports, binds: Mutex::default(), router, _detached: detached.drop_guard() }
    }

    fn handle(&self) -> Result<packet::Handle, ProtocolError> {
        self.handle
            .borrow()
            .clone()
            .ok_or_else(|| ProtocolError::Failed("packetd is out of reach".to_owned()))
    }

    async fn connect(&self, endpoint: Endpoint) -> Result<transport::Established, ProtocolError> {
        let mut placed = self.handle()?.connect(wire::connect(&endpoint)).await.map_err(failed)?;
        let established = match placed.established().await {
            Ok(established) => established,
            Err(why) => {
                log::info!("call to {endpoint} failed: {why}");
                return Err(ProtocolError::NotEstablished(why));
            }
        };
        let info = wire::info(&established);
        Ok(transport::Established {
            id: CircuitId(established.number),
            protocol: info.protocol,
            port: info.port,
            circuit: circuit::adapt(placed),
        })
    }

    async fn send_ui(
        &self,
        port: &port::Name,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: Bytes,
    ) -> Result<(), ProtocolError> {
        let mut binds = self.binds.lock().await;
        let key = (port.clone(), src);
        if !binds.contains_key(&key) {
            let bind = self.handle()?.bind(port.clone(), src, Vec::new()).await.map_err(failed)?;
            binds.insert(key.clone(), bind);
        }
        let pid = packet::ClientPid::try_from(0xF0).map_err(failed)?;
        let sent = match binds.get(&key) {
            Some(bind) => bind.send_ui(dst, path, pid, payload).await,
            None => return Err(failed("no bind")),
        };
        if sent.is_err() {
            binds.remove(&key);
        }
        sent.map_err(failed)
    }
}

fn failed(why: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::Failed(why.to_string())
}

#[derive(Default)]
struct Ports(RwLock<BTreeMap<port::Num, transport::Port>>);

impl Ports {
    fn offer(&self, offered: BTreeMap<port::Num, transport::Port>) {
        *self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner) = offered;
    }

    fn offered(&self) -> BTreeMap<port::Num, transport::Port> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

struct Attaching {
    channel: tonic::transport::Channel,
    listeners: Listeners,
    identity: Option<packet::Identity>,
    monitor: broadcast::Sender<MonitorFrame>,
    ports: Arc<Ports>,
    registered: watch::Sender<Option<packet::Handle>>,
}

impl Attaching {
    async fn run(self, router: watch::Receiver<Option<Arc<dyn transport::Router>>>) {
        let handle = self.register().await;
        self.configure(&handle).await;
        self.offer(&handle).await;
        let _ = self.registered.send(Some(handle.clone()));
        tokio::spawn(monitor(handle.clone(), self.monitor.clone()));
        let router = wanted(router).await;
        let mut tasks = tokio::task::JoinSet::new();
        for request in self.listeners.requests(&self.ports.offered()) {
            tasks.spawn(answer(handle.clone(), request, router.clone()));
        }
        let mut restarts = handle.instance();
        while restarts.changed().await.is_ok() {
            self.configure(&handle).await;
            self.offer(&handle).await;
        }
        tasks.join_all().await;
    }

    async fn register(&self) -> packet::Handle {
        let mut backoff = retrying();
        loop {
            match packet::Handle::register(self.channel.clone()).await {
                Ok(handle) => return handle,
                Err(why) => {
                    log::warn!("packetd is out of reach: {why}");
                    tokio::time::sleep(backoff.wait()).await;
                }
            }
        }
    }

    async fn configure(&self, handle: &packet::Handle) {
        let Some(identity) = &self.identity else { return };
        match identity.apply(handle).await {
            Ok(applied) => {
                log::info!("packetd configured: generation {}", applied.generation);
            }
            Err(why) => log::warn!("packetd will not take the station's identity: {why}"),
        }
    }

    async fn offer(&self, handle: &packet::Handle) {
        match handle.ports().await {
            Ok(names) => {
                let offered = wire::offered(names);
                log::info!("packetd offers {} port(s)", offered.len());
                self.ports.offer(offered);
            }
            Err(why) => log::warn!("packetd's ports: {why}"),
        }
    }
}

async fn wanted(
    mut router: watch::Receiver<Option<Arc<dyn transport::Router>>>,
) -> Arc<dyn transport::Router> {
    loop {
        let current = router.borrow_and_update().clone();
        if let Some(router) = current {
            return router;
        }
        if router.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn answer(handle: packet::Handle, on: packet::Listen, router: Arc<dyn transport::Router>) {
    let mut backoff = retrying();
    let mut listener = loop {
        match handle.listen(on.clone()).await {
            Ok(listener) => break listener,
            Err(why) => {
                log::warn!("packetd will not listen for {on:?}: {why}");
                if why.reason() == Some(packet_api::v1::ErrorReason::ProtocolNotOffered) {
                    return;
                }
                tokio::time::sleep(backoff.wait()).await;
            }
        }
    };
    loop {
        let held = listener.next().await;
        let router = router.clone();
        tokio::spawn(async move { take(held, &router).await });
    }
}

async fn take(held: packet::Held, router: &Arc<dyn transport::Router>) {
    let mut taken = match held.accept().await {
        Ok(taken) => taken,
        Err(why) => {
            log::info!("a held call could not be accepted: {why}");
            return;
        }
    };
    match taken.established().await {
        Ok(established) => {
            let info = wire::info(&established);
            log::info!("{} called {}", info.remote, info.local);
            router.route(info, circuit::adapt(taken)).await;
        }
        Err(why) => log::info!("a call accepted ended before it came up: {why}"),
    }
}

async fn monitor(handle: packet::Handle, frames: broadcast::Sender<MonitorFrame>) {
    let mut monitor = loop {
        match handle.monitor(Vec::new()).await {
            Ok(monitor) => break monitor,
            Err(why) => {
                log::warn!("packetd will not be monitored: {why}");
                tokio::time::sleep(LONGEST_RETRY).await;
            }
        }
    };
    loop {
        let seen = monitor.next().await;
        let _ = frames.send(wire::frame(seen));
    }
}

#[cfg(all(test, urf_loom))]
mod loom_models;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attachment {
    Attached { listeners: usize, circuits: usize },
    NotAttached,
    OutOfReach(String),
}

impl From<Result<&transport::Status, &ProtocolError>> for Attachment {
    fn from(status: Result<&transport::Status, &ProtocolError>) -> Self {
        match status {
            Ok(status) => Self::Attached {
                listeners: status.listeners.len(),
                circuits: status.circuits.len(),
            },
            Err(ProtocolError::NotConfigured) => Self::NotAttached,
            Err(why) => Self::OutOfReach(why.to_string()),
        }
    }
}

impl std::fmt::Display for Attachment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Attached { listeners, circuits } => {
                write!(f, "attached: {listeners} listener(s), {circuits} circuit(s)")
            }
            Self::NotAttached => f.write_str("not attached"),
            Self::OutOfReach(reason) => write!(f, "out of reach: {reason}"),
        }
    }
}
