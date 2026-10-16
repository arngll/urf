// SPDX-License-Identifier: ISC

mod advertised;
mod circuit;
mod wire;

use std::collections::BTreeMap;
use std::num::{NonZeroU16, NonZeroUsize};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use packet_api::v1::packet_server::Packet;
use packet_api::v1::station_server::Station;
use tokio::sync::mpsc;
use tokio_stream::{Stream, StreamExt};
use tonic::transport::server::Connected;
use tonic::{Request, Response, Status, Streaming};
use tonic_types::{ErrorDetails, StatusExt};
use tracing::{debug, info, warn};
use urf::listen::{Connection, connection_of};
use urf::types::station;
use urf_protocol::ax25::Pid;

use crate::acks::Timer;
use crate::listener::{self, Address, Kind, Ports};
use crate::objects::{self, Named, Number, Refused};
use crate::port;
use crate::rose;
use crate::router;
use crate::switch;
use advertised::{Advertised, Advertisement, Change};
use circuit::State;

const GRACE: Duration = Duration::from_secs(30);
const KEEPALIVE: Duration = Duration::from_secs(20);
const WINDOW: u32 = 16 * 1024;
const DOMAIN: &str = "packet.v1";
const DEFAULT_BACKLOG: NonZeroUsize = NonZeroUsize::new(8).unwrap();
const MAX_BACKLOG: usize = 1024;

fn default_hold(kind: Kind) -> Duration {
    match kind {
        Kind::Ax25 => Duration::from_secs(5),
        Kind::Netrom | Kind::Inp3 => Duration::from_secs(30),
        Kind::Rose => Duration::from_secs(60),
    }
}

const MAX_HOLD: Duration = Duration::from_secs(300);

pub(crate) fn status(code: tonic::Code, reason: v1::ErrorReason, message: &str) -> Status {
    let reason = reason.as_str_name().trim_start_matches("ERROR_REASON_");
    Status::with_error_details(
        code,
        message,
        ErrorDetails::with_error_info(reason, DOMAIN, std::collections::HashMap::new()),
    )
}

fn refused(refused: Refused) -> Status {
    match refused {
        Refused::NotRegistered => status(
            tonic::Code::FailedPrecondition,
            v1::ErrorReason::NotRegistered,
            "this connection has not registered",
        ),
        Refused::UnknownDescriptor => {
            status(tonic::Code::NotFound, v1::ErrorReason::UnknownDescriptor, "no such object")
        }
        Refused::StaleInstance => status(
            tonic::Code::FailedPrecondition,
            v1::ErrorReason::StaleInstance,
            "a descriptor of another instance",
        ),
        Refused::Stopping => {
            status(tonic::Code::Unavailable, v1::ErrorReason::Stopping, "packetd is stopping")
        }
    }
}

fn in_use() -> Status {
    status(tonic::Code::AlreadyExists, v1::ErrorReason::InUse, "another client holds that address")
}

fn wrong_state(state: State) -> Status {
    status(
        tonic::Code::FailedPrecondition,
        v1::ErrorReason::WrongState,
        &format!("the circuit is {:?}", state),
    )
}

fn duration(of: Duration) -> prost_types::Duration {
    prost_types::Duration {
        seconds: i64::try_from(of.as_secs()).unwrap_or(i64::MAX),
        nanos: i32::try_from(of.subsec_nanos()).unwrap_or(0),
    }
}

fn from_duration(d: &prost_types::Duration) -> Duration {
    Duration::from_secs(u64::try_from(d.seconds).unwrap_or(0))
        + Duration::from_nanos(u64::try_from(d.nanos).unwrap_or(0))
}

fn found_state(state: State) -> v1::Found {
    v1::Found { found: Some(v1::found::Found::State(state.wire().into())) }
}

fn forgotten() -> v1::Found {
    v1::Found { found: Some(v1::found::Found::Forgotten(v1::Forgotten {})) }
}

fn stale() -> v1::Found {
    v1::Found { found: Some(v1::found::Found::StaleInstance(v1::StaleInstance {})) }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Held {
    Ax25 { port: port::Id, address: station::Id },
    Netrom(station::Id),
    Rose(urf::types::rose::Address),
    Arngll { port: port::Id, address: Vec<u8> },
}

#[derive(Default)]
struct Holds(BTreeMap<Held, (Number, usize)>);

impl Holds {
    fn hold(&mut self, client: Number, held: Vec<Held>) -> Result<(), Status> {
        if held.iter().any(|h| self.0.get(h).is_some_and(|(owner, _)| *owner != client)) {
            return Err(in_use());
        }
        for h in held {
            self.0.entry(h).or_insert((client, 0)).1 += 1;
        }
        Ok(())
    }

    fn release(&mut self, held: &[Held]) {
        for h in held {
            if let Some((_, count)) = self.0.get_mut(h) {
                *count -= 1;
                if *count == 0 {
                    self.0.remove(h);
                }
            }
        }
    }
}

struct Listening {
    owner: Number,
    id: listener::Id,
    calls: listener::Calls,
    hold: Duration,
    backlog: NonZeroUsize,
    paclen: Option<NonZeroU16>,
    holds: Vec<Held>,
    request: v1::ListenRequest,
    offered: Vec<(Number, v1::Held)>,
    taking: Option<(tokio::task::AbortHandle, mpsc::Sender<Result<v1::CallsEvent, Status>>)>,
}

struct Bound {
    owner: Number,
    port: port::Id,
    address: BoundAddress,
    holds: Vec<Held>,
}

#[derive(Clone, Copy)]
enum BoundAddress {
    Ax25(station::Id),
    Arngll(urf::types::arngll::HamAddr),
}

#[derive(Default)]
struct Live {
    circuits: BTreeMap<Number, (circuit::Handle, Vec<Held>)>,
    listeners: BTreeMap<Number, Listening>,
    binds: BTreeMap<Number, Bound>,
    holds: Holds,
}

pub(crate) struct Inner {
    switch: switch::Handle,
    router: Option<router::Handle>,
    rose: Option<rose::Handle>,
    objects: objects::Handle,
    ack_timer: Box<dyn Timer>,
    hold_timer: Arc<dyn Timer>,
    advertised: Mutex<Advertised>,
    live: Mutex<Live>,
    forgotten: mpsc::UnboundedSender<Number>,
}

#[derive(Clone)]
pub(crate) struct Service {
    inner: Arc<Inner>,
}

impl std::ops::Deref for Service {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.inner
    }
}

impl Service {
    pub(crate) fn new(
        switch: switch::Handle,
        router: Option<router::Handle>,
        rose: Option<rose::Handle>,
    ) -> Self {
        Self::with_timers(switch, router, rose, crate::acks::Tokio, crate::acks::Tokio)
    }

    pub(crate) fn with_timers(
        switch: switch::Handle,
        router: Option<router::Handle>,
        rose: Option<rose::Handle>,
        ack_timer: impl Timer + 'static,
        timer: impl Timer + 'static,
    ) -> Self {
        let timer: Arc<dyn Timer> = Arc::new(timer);
        let (objects, mut reaped) = objects::start(
            objects::Instance::random().unwrap_or(objects::Instance([0; 16])),
            objects::Key::random().unwrap_or(objects::Key([0; 64])),
            GRACE,
            Arc::clone(&timer),
        );
        let (forgotten, mut forgetting) = mpsc::unbounded_channel();
        let service = Self {
            inner: Arc::new(Inner {
                switch,
                router,
                rose,
                objects,
                ack_timer: Box::new(ack_timer),
                hold_timer: timer,
                advertised: Mutex::new(Advertised::default()),
                live: Mutex::new(Live::default()),
                forgotten,
            }),
        };
        let weak = Arc::downgrade(&service.inner);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(client) = reaped.recv() => {
                        let Some(inner) = weak.upgrade() else { return };
                        Service { inner }.reap(client).await;
                    }
                    Some(number) = forgetting.recv() => {
                        let Some(inner) = weak.upgrade() else { return };
                        Service { inner }.forget(number);
                    }
                    else => return,
                }
            }
        });
        service
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn connection_lost(&self, connection: Connection) {
        self.objects.connection_lost(connection);
    }

    async fn reap(&self, client: Number) {
        let (circuits, listeners, binds): (Vec<_>, Vec<_>, Vec<_>) = {
            let live = self.live();
            (
                live.circuits
                    .iter()
                    .filter(|(_, (c, _))| c.owner == client)
                    .map(|(_, (c, _))| c.clone())
                    .collect(),
                live.listeners.iter().filter(|(_, l)| l.owner == client).map(|(n, _)| *n).collect(),
                live.binds.iter().filter(|(_, b)| b.owner == client).map(|(n, _)| *n).collect(),
            )
        };
        info!(client = client.0, "client reaped");
        for listener in listeners {
            self.close_listener(listener);
        }
        for bind in binds {
            self.close_bind(bind);
        }
        for circuit in circuits {
            circuit.up(circuit::Up::Disconnect).await;
        }
    }

    fn forget(&self, number: Number) {
        let mut live = self.live();
        if let Some((_, holds)) = live.circuits.remove(&number) {
            live.holds.release(&holds);
        }
    }

    fn close_listener(&self, number: Number) -> bool {
        let Some(listening) = self.live().listeners.remove(&number) else {
            return false;
        };
        self.switch.listeners().remove(listening.id);
        listening.calls.close();
        self.release(listening.id);
        self.live().holds.release(&listening.holds);
        true
    }

    fn close_bind(&self, number: Number) -> bool {
        let mut live = self.live();
        let Some(bound) = live.binds.remove(&number) else {
            return false;
        };
        live.holds.release(&bound.holds);
        true
    }

    fn lock_advertised(&self) -> MutexGuard<'_, Advertised> {
        self.advertised.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn advertise(&self, listener: listener::Id, advertisement: Advertisement) {
        let changes = self.lock_advertised().hold(listener, advertisement);
        self.tell(changes);
    }

    fn release(&self, listener: listener::Id) {
        let changes = self.lock_advertised().release(listener);
        self.tell(changes);
    }

    fn tell(&self, changes: Vec<Change>) {
        if let Some(router) = &self.router {
            for change in changes {
                change.tell(router);
            }
        }
    }

    async fn client(&self, on: Connection) -> Result<Number, Status> {
        self.objects.client_of(on).await.map_err(refused)
    }

    async fn named(
        &self,
        on: Connection,
        kind: objects::Kind,
        descriptor: Option<Vec<u8>>,
    ) -> Result<Named, Status> {
        let descriptor = descriptor.ok_or_else(|| wire::malformed("descriptor", "not set"))?;
        self.objects.named(on, kind, descriptor).await.map_err(refused)
    }

    async fn circuit(
        &self,
        on: Connection,
        descriptor: Option<v1::Circuit>,
    ) -> Result<Result<circuit::Handle, v1::Found>, Status> {
        match self.named(on, objects::Kind::Circuit, descriptor.map(|c| c.descriptor)).await? {
            Named::Stale => Ok(Err(stale())),
            Named::Ours(number) => {
                Ok(self.live().circuits.get(&number).map(|(c, _)| c.clone()).ok_or_else(forgotten))
            }
        }
    }

    fn offered(&self) -> (bool, bool, bool) {
        (
            self.router.is_some(),
            self.rose.is_some(),
            self.switch.port_list().iter().any(|port| port.id != port::LOCAL),
        )
    }

    fn port_name(&self, id: port::Id) -> String {
        self.switch.port_name(id).unwrap_or_else(|| port::Name::of_unknown(id)).to_string()
    }

    fn port_named(&self, name: &str, field: &str) -> Result<port::Id, Status> {
        urf::types::port::Name::parse(name).map_err(|e| wire::malformed(field, &e.to_string()))?;
        self.switch
            .port_named(name)
            .ok_or_else(|| wire::malformed(field, &format!("there is no port named {name:?}")))
    }

    async fn open(
        &self,
        owner: Number,
        opened: impl FnOnce(Number) -> circuit::Opened,
        holds: Vec<Held>,
    ) -> Result<(Number, Vec<u8>, circuit::Handle), Status> {
        self.live().holds.hold(owner, holds.clone())?;
        let (number, descriptor) = match self.objects.issue_for(owner, objects::Kind::Circuit).await
        {
            Ok(issued) => issued,
            Err(e) => {
                self.live().holds.release(&holds);
                return Err(refused(e));
            }
        };
        let handle = circuit::connecting(opened(number), self.forgotten.clone());
        self.live().circuits.insert(number, (handle.clone(), holds));
        Ok((number, descriptor, handle))
    }
}

pub(crate) struct Accepted<IO> {
    io: IO,
    connection: Connection,
    service: Service,
}

impl<IO> Connected for Accepted<IO> {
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

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> std::task::Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
}

impl Service {
    pub(crate) fn incoming<IO, S>(
        &self,
        listener: S,
    ) -> impl Stream<Item = std::io::Result<Accepted<IO>>> + Send + 'static
    where
        S: Stream<Item = std::io::Result<IO>> + Send + 'static,
        IO: Connected<ConnectInfo = Connection> + Send + 'static,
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
}

pub(crate) fn server(service: Service) -> tonic::transport::server::Router {
    tonic::transport::Server::builder()
        .initial_stream_window_size(WINDOW)
        .http2_keepalive_interval(Some(KEEPALIVE))
        .http2_keepalive_timeout(Some(Duration::from_secs(10)))
        .add_service(v1::packet_server::PacketServer::new(service.clone()))
        .add_service(v1::station_server::StationServer::new(service))
}

pub(crate) fn serve(
    runtime: &tokio::runtime::Handle,
    listen: &urf::listen::Listen,
    switch: switch::Handle,
    router: Option<router::Handle>,
    rose: Option<rose::Handle>,
    health: tonic_health::pb::health_server::HealthServer<
        impl tonic_health::pb::health_server::Health,
    >,
) -> std::io::Result<urf::listen::Listen> {
    let service = {
        let _runtime = runtime.enter();
        Service::new(switch, router, rose)
    };
    let server = server(service.clone()).add_service(health);
    let bound = runtime.block_on(urf::listen::bind(listen))?;
    let at = bound.at()?;
    let incoming = service.incoming(bound.incoming());
    let serving = at.to_string();
    runtime.spawn(async move {
        info!(at = %serving, "serving packet.v1");
        if let Err(e) = urf::listen::serve(incoming, server).await {
            warn!(error = %e, "packet server stopped");
        }
    });
    debug!("packet server spawned");
    Ok(at)
}

type Events<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

fn events<T: Send + 'static>(rx: mpsc::Receiver<Result<T, Status>>) -> Events<T> {
    Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx))
}

mod serving;

#[cfg(test)]
mod tests;
