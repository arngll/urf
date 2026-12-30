// SPDX-License-Identifier: ISC

//! Design: [packet-api](/docs/packetd/design/packet-api.md)

mod calls;
mod circuit;
mod descriptors;
pub mod handed;
mod listening;
mod wire;

use calls::Carries;
use descriptors::Descriptors;
pub use listening::Listeners;

use std::collections::BTreeMap;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::monitor::wire::{Event, Watch, Watched};
use crate::packet::identity::Identity;
use crate::packet::{Control, Error, Gone, Handle, calls as protocols};
use crate::retry::Backoff;
use crate::session;
use crate::station;
use crate::station::wire::{NeighborStatus, Routes};
use crate::stationd;
use crate::stationd::lookup::{Lookup, Service};
use crate::sync::RwLock;
use crate::transport::{self, CircuitId, Endpoint};
use crate::{ax25, netrom, port};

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
    NotConnected(#[from] NotConnected),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotConnected {
    #[error("busy")]
    Refused,
    #[error("timed out")]
    TimedOut,
    #[error("no route")]
    NoRoute,
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Packetd(String),
}

#[derive(Debug, Clone)]
pub struct Sockets {
    pub control: crate::dial::SocketPath,
    pub clients: crate::dial::Address,
    pub descriptors: Option<crate::dial::SocketPath>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Networks {
    pub routes: Routes,
    pub neighbors: Vec<NeighborStatus>,
    pub neighbor_links: Vec<ax25::wire::NeighborLink>,
}

impl Networks {
    pub fn netrom(&self) -> netrom::routing::Tables {
        wire::tables(&self.routes, &self.neighbors)
    }
}

pub struct Protocol(Inner);

enum Inner {
    NotConfigured,
    Attached(Attached),
    #[cfg(any(test, feature = "test-util"))]
    Scripted(Scripted),
}

impl Protocol {
    pub fn none() -> Self {
        Self(Inner::NotConfigured)
    }

    pub fn attach(address: &crate::dial::Address, monitor: broadcast::Sender<Event>) -> Self {
        let channel = dial(address);
        Self(Inner::Attached(Attached::new(monitor, |attaching, _| attaching.attach(channel))))
    }

    pub async fn found_by(
        lookup: &Lookup,
        monitor: broadcast::Sender<Event>,
    ) -> Result<Self, stationd::Error> {
        let address = lookup.find(Service::Packetd).await?;
        Ok(Self::attach(&address, monitor))
    }

    pub async fn over(client: Handle, monitor: broadcast::Sender<Event>) -> Self {
        let attached = Attached::new(monitor, |attaching, _| attaching.keep(client));
        attached.until_registered().await;
        Self(Inner::Attached(attached))
    }

    pub fn bring_up(
        sockets: Sockets,
        listeners: Listeners,
        identity: Option<Identity>,
        monitor: broadcast::Sender<Event>,
    ) -> Self {
        let Sockets { control, clients, descriptors } = sockets;
        let control = Control::over(dial(&control.into()));
        let stopping = Stopping::default();
        let station = Station {
            control: control.clone(),
            clients: dial(&clients),
            descriptors,
            listeners,
            identity,
            stopping: stopping.clone(),
        };
        let attached =
            Attached::new(monitor, |attaching, router| attaching.bring_up(station, router));
        Self(Inner::Attached(Attached { control: Some(control), stopping, ..attached }))
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn double(scripted: Scripted) -> Self {
        Self(Inner::Scripted(scripted))
    }

    pub async fn connect(&self, endpoint: Endpoint) -> Result<session::Established, ProtocolError> {
        self.connect_with_paclen(endpoint, None).await
    }

    pub async fn connect_with_paclen(
        &self,
        endpoint: Endpoint,
        paclen: Option<NonZeroU16>,
    ) -> Result<session::Established, ProtocolError> {
        match &self.0 {
            Inner::NotConfigured => {
                log::debug!("call to {endpoint} refused: no packetd configured");
                Err(ProtocolError::NotConfigured)
            }
            Inner::Attached(attached) => attached.connect(endpoint, paclen).await,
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

    pub async fn paclen(&self, port: &port::Name) -> Result<NonZeroU16, ProtocolError> {
        match &self.0 {
            Inner::NotConfigured => Err(ProtocolError::NotConfigured),
            Inner::Attached(attached) => attached.paclen(port).await,
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(scripted) => {
                scripted.paclens.get(port).copied().ok_or_else(not_offered)
            }
        }
    }

    pub async fn routes(&self) -> Result<netrom::routing::Tables, ProtocolError> {
        match &self.0 {
            Inner::NotConfigured => Err(ProtocolError::NotConfigured),
            Inner::Attached(attached) => {
                let handle = attached.handle()?;
                let routes = handle.routes().await.map_err(failed)?;
                let neighbors = handle.neighbors().await.map_err(failed)?;
                Ok(wire::tables(&routes, &neighbors))
            }
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(scripted) => {
                let networks = scripted.networks.as_ref().ok_or(ProtocolError::NotConfigured)?;
                Ok(networks.netrom())
            }
        }
    }

    pub async fn networks(&self) -> Result<Networks, ProtocolError> {
        match &self.0 {
            Inner::NotConfigured => Err(ProtocolError::NotConfigured),
            Inner::Attached(attached) => {
                let handle = attached.handle()?;
                Ok(Networks {
                    routes: handle.routes().await.map_err(failed)?,
                    neighbors: handle.neighbors().await.map_err(failed)?,
                    neighbor_links: handle.objects().await.map_err(failed)?.neighbor_links,
                })
            }
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(scripted) => {
                scripted.networks.clone().ok_or(ProtocolError::NotConfigured)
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

    pub async fn until_attached(&self) {
        if let Inner::Attached(attached) = &self.0 {
            attached.until_registered().await;
        }
    }

    pub fn listen(&self, router: Arc<dyn session::Router>) {
        if let Inner::Attached(attached) = &self.0 {
            let _ = attached.router.send(Some(router));
        }
    }

    pub fn stop_listening(&self) {
        if let Inner::Attached(attached) = &self.0 {
            attached.stopping.listening.cancel();
        }
    }

    pub fn stop_bringing_up(&self) {
        if let Inner::Attached(attached) = &self.0 {
            attached.stopping.bringing_up.cancel();
        }
    }

    pub async fn quiesce(&self, answers: Duration) -> Result<u32, ProtocolError> {
        match &self.0 {
            Inner::NotConfigured => Err(ProtocolError::NotConfigured),
            Inner::Attached(attached) => attached.quiesce(answers).await,
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(scripted) => match &scripted.quiesce {
                Some(quiesce) => quiesce(),
                None => Err(ProtocolError::NotConfigured),
            },
        }
    }

    pub fn refused(&self) -> impl Future<Output = String> + Send + use<> {
        let refused = match &self.0 {
            Inner::Attached(attached) => Some(attached.refused.clone()),
            Inner::NotConfigured => None,
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(_) => None,
        };
        async move {
            if let Some(mut refused) = refused
                && let Ok(why) = refused.wait_for(Option::is_some).await
                && let Some(why) = why.clone()
            {
                return why;
            }
            std::future::pending().await
        }
    }

    pub fn serving_clients(&self) -> impl Future<Output = ()> + Send + use<> {
        let registered = match &self.0 {
            Inner::Attached(attached) => Some(attached.handle.clone()),
            Inner::NotConfigured => None,
            #[cfg(any(test, feature = "test-util"))]
            Inner::Scripted(_) => None,
        };
        async move {
            let serving = match registered {
                Some(mut handle) => handle.wait_for(Option::is_some).await.is_ok(),
                None => false,
            };
            if !serving {
                std::future::pending::<()>().await;
            }
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
pub type Dial = Box<
    dyn Fn(
            Endpoint,
        )
            -> futures_util::future::BoxFuture<'static, Result<session::Established, ProtocolError>>
        + Send
        + Sync,
>;

#[cfg(any(test, feature = "test-util"))]
pub type SendUi = Box<dyn Fn(SentUi) -> Result<(), ProtocolError> + Send + Sync>;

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
    pub paclens: BTreeMap<port::Name, NonZeroU16>,
    pub dial: Option<Dial>,
    pub ui: Option<SendUi>,
    pub networks: Option<Networks>,
    pub status: Option<transport::Status>,
    pub quiesce: Option<Quiesce>,
}

#[cfg(any(test, feature = "test-util"))]
pub type Quiesce = Box<dyn Fn() -> Result<u32, ProtocolError> + Send + Sync>;

#[cfg(any(test, feature = "test-util"))]
impl Scripted {
    async fn connect(&self, endpoint: Endpoint) -> Result<session::Established, ProtocolError> {
        match &self.dial {
            Some(dial) => dial(endpoint).await,
            None => Err(ProtocolError::NotConfigured),
        }
    }

    fn send_ui(&self, sent: SentUi) -> Result<(), ProtocolError> {
        let send = self.ui.as_ref().ok_or(ProtocolError::NotConfigured)?;
        send(sent)
    }
}

fn retrying() -> Backoff {
    Backoff::doubling(FIRST_RETRY, LONGEST_RETRY)
}

pub fn dial(address: &crate::dial::Address) -> tonic::transport::Channel {
    crate::dial::connect_lazy(
        address,
        &address
            .endpoint()
            .connect_timeout(CONNECT_TIMEOUT)
            .initial_stream_window_size(WINDOW)
            .http2_keep_alive_interval(KEEPALIVE),
    )
}

#[derive(Clone, Default)]
struct Stopping {
    listening: CancellationToken,
    bringing_up: CancellationToken,
}

struct Attached {
    control: Option<Control>,
    stopping: Stopping,
    handle: watch::Receiver<Option<Handle>>,
    refused: watch::Receiver<Option<String>>,
    ports: Arc<Ports>,
    router: watch::Sender<Option<Arc<dyn session::Router>>>,
    _detached: tokio_util::sync::DropGuard,
}

impl Attached {
    fn new<Run>(
        monitor: broadcast::Sender<Event>,
        run: impl FnOnce(Attaching, Routing) -> Run,
    ) -> Self
    where
        Run: Future<Output = ()> + Send + 'static,
    {
        let ports = Arc::new(Ports::default());
        let (router, waiting) = watch::channel(None);
        let (registered, handle) = watch::channel(None);
        let (refusing, refused) = watch::channel(None);
        let detached = CancellationToken::new();
        let attaching = Attaching { monitor, ports: ports.clone(), registered, refused: refusing };
        let running = run(attaching, waiting);
        let until = detached.clone();
        tokio::spawn(async move { until.run_until_cancelled(running).await });
        Self {
            control: None,
            stopping: Stopping::default(),
            handle,
            refused,
            ports,
            router,
            _detached: detached.drop_guard(),
        }
    }

    async fn quiesce(&self, answers: Duration) -> Result<u32, ProtocolError> {
        let control = self.control.as_ref().ok_or(ProtocolError::NotConfigured)?;
        let info = answered_within(answers, control.info()).await?;
        answered_within(info.disconnect_within.saturating_add(answers), control.quiesce()).await
    }

    fn handle(&self) -> Result<Handle, ProtocolError> {
        self.handle
            .borrow()
            .clone()
            .ok_or_else(|| ProtocolError::Failed("packetd is out of reach".to_owned()))
    }

    async fn until_registered(&self) {
        let mut handle = self.handle.clone();
        let _ = tokio::time::timeout(CONNECT_TIMEOUT, handle.wait_for(Option::is_some)).await;
    }

    async fn connect(
        &self,
        endpoint: Endpoint,
        paclen: Option<NonZeroU16>,
    ) -> Result<session::Established, ProtocolError> {
        use protocols::Ax25;
        self.until_registered().await;
        let handle = self.handle()?;
        let called = endpoint.to_string();
        let placed = match calls::Dial::new(endpoint, paclen).map_err(failed)? {
            calls::Dial::Ax25 { from, dial } => established(handle.call::<Ax25>(from, dial).await),
            calls::Dial::Netrom { name, user, options } => {
                established(handle.call_node_or_alias(name, user, options).await)
            }
            calls::Dial::Rose { user, dial } => established(handle.call_rose(user, dial).await),
        };
        if let Err(why) = &placed {
            log::info!("call to {called} failed: {why}");
        }
        placed
    }

    async fn send_ui(
        &self,
        port: &port::Name,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: Bytes,
    ) -> Result<(), ProtocolError> {
        let send = ax25::wire::Send {
            port: port.clone(),
            source: src,
            destination: dst,
            via: calls::path(path).map_err(failed)?,
            pid: ax25::wire::ClientPid::TEXT,
            info: payload,
            mode: None,
        };
        self.handle()?.send(send).await.map_err(failed)
    }

    async fn paclen(&self, port: &port::Name) -> Result<NonZeroU16, ProtocolError> {
        let ports = self.handle()?.ports().await.map_err(failed)?;
        let described = ports.iter().find(|offered| offered.name == *port);
        Ok(described.ok_or_else(not_offered)?.paclen)
    }
}

fn established<P: Carries>(
    placed: Result<crate::packet::Circuit<P>, crate::packet::NotConnected<P>>,
) -> Result<session::Established, ProtocolError> {
    let placed = placed.map_err(calls::not_connected)?;
    let id = CircuitId(placed.number());
    let info = P::info(placed.established());
    let port = info.port().cloned();
    let circuit = circuit::adapt(placed).circuit;
    Ok(session::Established { id, protocol: info.protocol, port, circuit })
}

async fn answered_within<T>(
    within: Duration,
    answer: impl Future<Output = Result<T, Error>>,
) -> Result<T, ProtocolError> {
    let late = || failed(format_args!("packetd did not answer within {} s", within.as_secs_f64()));
    tokio::time::timeout(within, answer).await.map_err(|_| late())?.map_err(failed)
}

fn failed(why: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::Failed(why.to_string())
}

fn not_offered() -> ProtocolError {
    failed("packetd offers no such port")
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

type Routing = watch::Receiver<Option<Arc<dyn session::Router>>>;

struct Attaching {
    monitor: broadcast::Sender<Event>,
    ports: Arc<Ports>,
    registered: watch::Sender<Option<Handle>>,
    refused: watch::Sender<Option<String>>,
}

enum Prepared {
    Ready { handle: Handle, descriptors: Option<Arc<Descriptors>> },
    Refused(Error),
}

struct Station {
    control: Control,
    clients: tonic::transport::Channel,
    descriptors: Option<crate::dial::SocketPath>,
    listeners: Listeners,
    identity: Option<Identity>,
    stopping: Stopping,
}

impl Attaching {
    async fn attach(self, channel: tonic::transport::Channel) {
        let handle = Handle::attach(channel).await;
        let mut registrations = handle.registration();
        self.offer(&handle).await;
        let _ = self.registered.send(Some(handle.clone()));
        let offering = async {
            while registrations.changed().await.is_ok() {
                self.offer(&handle).await;
            }
        };
        tokio::join!(monitor(&handle, &self.monitor), offering);
    }

    async fn keep(self, client: Handle) {
        self.offer(&client).await;
        let _ = self.registered.send(Some(client.clone()));
        monitor(&client, &self.monitor).await;
        let _ = self.registered.send(None);
    }

    async fn bring_up(self, station: Station, router: Routing) {
        loop {
            let mut backoff = retrying();
            let preparing = backoff.until_ok("packetd is not brought up yet", || station.prepare());
            let bringing_up = &station.stopping.bringing_up;
            let Some(prepared) = bringing_up.run_until_cancelled(preparing).await else {
                return;
            };
            let (handle, descriptors) = match prepared {
                Prepared::Ready { handle, descriptors } => (handle, descriptors),
                Prepared::Refused(why) => {
                    log::error!("packetd will not take the station's identity: {why}");
                    let _ = self.refused.send(Some(why.to_string()));
                    return;
                }
            };
            let over = handle.registration().borrow().over();
            let serving = async {
                self.offer(&handle).await;
                let _ = self.registered.send(Some(handle.clone()));
                let offered = self.ports.offered();
                let serving = station.serve(&handle, descriptors, offered, router.clone());
                tokio::join!(monitor(&handle, &self.monitor), serving);
            };
            over.run_until_cancelled(serving).await;
            let _ = self.registered.send(None);
            if bringing_up.is_cancelled() {
                return;
            }
            log::warn!("packetd has ended the station's registration; bringing it up again");
        }
    }

    async fn offer(&self, handle: &Handle) {
        match handle.ports().await {
            Ok(ports) => {
                let offered = wire::offered(ports);
                log::info!("packetd offers {} port(s)", offered.len());
                self.ports.offer(offered);
            }
            Err(why) => log::warn!("packetd's ports: {why}"),
        }
    }
}

impl Station {
    async fn prepare(&self) -> Result<Prepared, Error> {
        match self.configure().await {
            Ok(()) => {}
            Err(why) if why.is_out_of_reach() => return Err(why),
            Err(why) => return Ok(Prepared::Refused(why)),
        }
        self.control.serve_clients().await?;
        let handle = Handle::register_once(self.clients.clone()).await?;
        let descriptors = match &self.descriptors {
            Some(at) => Some(Arc::new(Descriptors::connect(handle.clone(), at.clone()).await?)),
            None => None,
        };
        Ok(Prepared::Ready { handle, descriptors })
    }

    async fn configure(&self) -> Result<(), Error> {
        let Some(identity) = &self.identity else { return Ok(()) };
        let generation = identity.apply(&self.control).await?;
        log::info!("packetd configured: generation {generation}");
        Ok(())
    }

    async fn serve(
        &self,
        handle: &Handle,
        descriptors: Option<Arc<Descriptors>>,
        offered: BTreeMap<port::Num, transport::Port>,
        router: Routing,
    ) {
        let (opening, opened) = listening::opening();
        let listeners = self.listeners.clone();
        let answering = async {
            let router = wanted(router).await;
            let at = listening::At { handle: handle.clone(), router, descriptors };
            listening::answer(at, listeners, self.identity.as_ref(), offered, opening).await;
        };
        let starting = async {
            opened.every_listener().await;
            retrying()
                .until_ok("packetd will not start its ports", || self.control.start_ports())
                .await;
            log::info!("packetd's ports are started");
        };
        tokio::join!(self.stopping.listening.run_until_cancelled(answering), starting);
    }
}

async fn wanted(mut router: Routing) -> Arc<dyn session::Router> {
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

async fn monitor(handle: &Handle, events: &broadcast::Sender<Event>) {
    let everything = Watch {
        watched: Watched::Both,
        ports: Vec::new(),
        directions: Vec::new(),
        ax25: None,
        arngll: None,
    };
    let mut backoff = retrying();
    let mut monitor = loop {
        match handle.monitor(everything.clone()).await {
            Ok(monitor) => break monitor,
            Err(Error::Gone(Gone::Ended)) => return,
            Err(why) => log::warn!("packetd will not be monitored: {why}"),
        }
        tokio::time::sleep(backoff.wait()).await;
    };
    while let Some(event) = monitor.next().await {
        let _ = events.send(event);
    }
}

#[cfg(all(test, urf_loom))]
mod loom_models;

#[cfg(any(test, feature = "test-util"))]
pub mod testing;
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
            Ok(status) => {
                Self::Attached { listeners: status.listeners, circuits: status.circuits.len() }
            }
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
