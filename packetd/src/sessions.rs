// SPDX-License-Identifier: MIT

//! Serving sessions to the session daemon.
//!
//! ukza is the server and the session daemon the client.  `Listen`
//! creates a listener, `Accept` takes one and returns connections, and
//! `Connect` places a call.  Each circuit is a stream of its own, so
//! one busy circuit does not stop the rest.
//!
//! What a client's connection makes is that connection's: a listener
//! is unknown to any other connection, and when the connection ends,
//! however it ends, its listeners go with it, so that no caller is
//! answered on behalf of a daemon that is not there.  The end of a
//! connection is seen where it is certain, in the drop of the socket
//! hyper held for it.
//!
//! Design: usrv's `docs/design/session-interface.md`.
//!
//! # Backpressure
//!
//! Every hop between the radio and the application is a bounded buffer
//! that is waited on rather than dropped, so a reader that stops
//! reading stops the writer:
//!
//! - the response stream pulls straight from the session, so gRPC's
//!   own flow control decides how fast it is drained;
//! - the session's channel is small, so a stream that is not being
//!   read stops the link thread draining the receive window;
//! - the receive window then fills and the link sends RNR.
//!
//! The same holds for a writer that outruns the link:
//!
//! - the link takes a request from the session only when it holds
//!   nothing the transmit window refused, so a full window fills the
//!   session's channel;
//! - the pump then waits on that channel and stops reading the
//!   request stream;
//! - the stream window the server offers, [`WINDOW`], then fills and
//!   gRPC's flow control stops the client.
//!
//! Nothing here may buffer circuit data on the side.  A queue of our
//! own between those two would break the chain by absorbing everything
//! one end sends, and the other would never be told to wait.

// Every handler returns Result<_, Status>, and tonic's Status is
// large.  That is the shape of the interface we are implementing, not
// a choice available here.
#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use tokio_stream::{Stream, StreamExt};

/// How far ahead of the link a client may write on one circuit, in
/// bytes.
///
/// This is the stream window the server offers.  Past it, a client
/// that writes faster than the link can transmit is made to wait by
/// gRPC's own flow control, the same way the client's window stops
/// the engine in the other direction.  hyper's default of 1 MiB is
/// over two hours at 1200 baud queued where no session can see it.
///
/// The connection window is left at hyper's default.  It is shared by
/// every circuit on the connection, so it must hold many of these,
/// or one stalled circuit would stop the rest.
const WINDOW: u32 = 16 * 1024;
use tonic::{Request, Response, Status, Streaming};
use tracing::{debug, info, warn};

use protocol::Callsign;
use protocol::ax25::Pid;
use protocol::netrom::routing::{Alias, Quality};
use protocol::station::{self, Ssid};

use crate::listener::{self, Address, Kind, Ports};
use crate::port;
use crate::rose;
use crate::router;
use crate::session::{self, Received};
use crate::switch;
use protocol::hamaddr::HamAddr;
use protocol::rose::address::RoseAddress;

use usession::sessions_server::Sessions;
use usession::{
    CircuitStatus, CloseListenerReply, CloseListenerRequest, Established, Failed, FailureReason,
    FromEngine, Inbound, ListenReply, ListenRequest, ListenerStatus, Message, Outbound, Port,
    PortsReply, PortsRequest, RecvMsgRequest, RoutesReply, RoutesRequest, SendMsgReply,
    SendMsgRequest, StatusReply, StatusRequest,
};

/// The stream every circuit RPC returns.
type CircuitStream = Pin<Box<dyn Stream<Item = Result<FromEngine, Status>> + Send>>;

/// A circuit that is up, as `Status` reports it.
#[derive(Clone)]
struct Live {
    protocol: usession::Protocol,
    remote: Address,
    local: Address,
    /// The operator behind the circuit, where the protocol names one
    /// apart from its addresses.
    user: Option<station::Id>,
    /// The port a link is on, or a circuit's frames arrived on; a
    /// circuit this node placed has none.
    port: Option<port::Id>,
    opened_unix_ms: i64,
    inbound: bool,
}

/// A client's connection to the engine, as the requests on it see it.
///
/// tonic puts it in every request's extensions, from
/// [`Accepted::connect_info`].  What a connection made is its own:
/// its listeners are unknown to any other connection, and go when it
/// goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Connection(u64);

/// One accepted connection's socket, and the connection's identity.
///
/// hyper owns it for as long as the connection lasts and drops it
/// when the connection ends, whichever end ended it.  That drop is
/// the engine's word that the client is gone: everything the
/// connection owned goes with it.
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
    /// The connections accepted from `listener`, each knowing itself.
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
                connection: Connection(service.next_connection.fetch_add(1, Ordering::Relaxed)),
                service: service.clone(),
            })
        })
    }
}

/// The connection a request came in on.
fn connection_of<T>(request: &Request<T>) -> Result<Connection, Status> {
    request
        .extensions()
        .get::<Connection>()
        .copied()
        .ok_or_else(|| Status::internal("a request from no connection"))
}

/// The session interface, as ukza serves it.
///
/// Cloned per connection by tonic, so the state is behind one `Arc`
/// rather than the whole service being wrapped in one -- the service
/// trait and `Arc` are both foreign, so it cannot be implemented for
/// `Arc<Service>`.
#[derive(Clone)]
pub(crate) struct Service {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    switch: switch::Handle,
    /// The NET/ROM router, where the node does NET/ROM.
    router: Option<router::Handle>,
    /// The ROSE thread, where the node does ROSE.
    rose: Option<rose::Handle>,
    /// Listener ids handed out, by the connection that owns each, so
    /// `CloseListener` and `Accept` find only their own and `Status`
    /// names them all.  The queue each one delivers to lives here
    /// because `Accept` needs it and the switch does not.
    listeners: std::sync::Mutex<BTreeMap<(Connection, u64), ListenerEntry>>,
    circuits: std::sync::Mutex<BTreeMap<u64, Live>>,
    next_circuit: AtomicU64,
    next_connection: AtomicU64,
}

struct ListenerEntry {
    id: listener::Id,
    calls: listener::Calls,
    /// The applications it advertises, withdrawn with it.
    advertised: Vec<station::Id>,
}

/// How many calls a listener holds when the client does not say, or
/// says none.
const DEFAULT_BACKLOG: NonZeroUsize = NonZeroUsize::new(8).unwrap();

impl Service {
    pub(crate) fn new(
        switch: switch::Handle,
        router: Option<router::Handle>,
        rose: Option<rose::Handle>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                switch,
                router,
                rose,
                listeners: std::sync::Mutex::new(BTreeMap::new()),
                circuits: std::sync::Mutex::new(BTreeMap::new()),
                next_connection: AtomicU64::new(1),
                next_circuit: AtomicU64::new(1),
            }),
        }
    }
}

impl std::ops::Deref for Service {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.inner
    }
}

impl Inner {
    /// What a listener at `address` asks to be advertised as: each
    /// alias at its quality, reaching the station listened on.
    fn advertisements(
        &self,
        address: &Address,
        wanted: &[usession::Advertisement],
    ) -> Result<Vec<(station::Id, Alias, Quality)>, Status> {
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let Address::Station(callsign) = address else {
            return Err(Status::invalid_argument(
                "an advertisement needs a station to advertise",
            ));
        };
        if self.router.is_none() {
            return Err(Status::invalid_argument("this node does no NET/ROM"));
        }
        wanted
            .iter()
            .map(|a| {
                let text = a.alias.as_ref().map_or("", |a| a.alias.as_str());
                let alias = Alias::new(text).ok_or_else(|| {
                    Status::invalid_argument(format!(
                        "{text:?} is not an alias (1 to 6 characters)"
                    ))
                })?;
                let quality = u8::try_from(a.quality)
                    .ok()
                    .and_then(Quality::new)
                    .ok_or_else(|| {
                        Status::invalid_argument(format!("{} is not a quality (1-255)", a.quality))
                    })?;
                Ok((*callsign, alias, quality))
            })
            .collect()
    }

    fn lock_listeners(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<(Connection, u64), ListenerEntry>> {
        self.listeners.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A client's connection has ended: what it owned goes with it.
    fn connection_lost(&self, connection: Connection) {
        let gone: Vec<ListenerEntry> = {
            let mut table = self.lock_listeners();
            let keys: Vec<_> = table
                .range((connection, 0)..=(connection, u64::MAX))
                .map(|(k, _)| *k)
                .collect();
            keys.into_iter().filter_map(|k| table.remove(&k)).collect()
        };
        for entry in gone {
            self.switch.listeners().remove(entry.id);
            self.withdraw(&entry);
            info!(
                connection = connection.0,
                listener = entry.id.0,
                "listener closed with its connection"
            );
        }
    }

    fn lock_circuits(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Live>> {
        self.circuits.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A listener's advertisements go with it.
    fn withdraw(&self, entry: &ListenerEntry) {
        if let Some(router) = &self.router {
            for callsign in &entry.advertised {
                router.withdraw(*callsign);
            }
        }
    }
}

/// Why a circuit could not be opened, as the client is told.
fn failure_of(why: session::Closed) -> (FailureReason, &'static str) {
    match why {
        session::Closed::Timeout => (FailureReason::Timeout, "no answer"),
        session::Closed::Normal => (FailureReason::Refused, ""),
        session::Closed::LinkFailure => (FailureReason::NoRoute, "link failed"),
        session::Closed::NoRoute => (FailureReason::NoRoute, ""),
        session::Closed::AlreadyLinked => (FailureReason::AlreadyLinked, ""),
        session::Closed::InternodeLink => (
            FailureReason::AlreadyLinked,
            "the link to that station is an internode link",
        ),
        session::Closed::Busy => (FailureReason::Busy, ""),
        // No reason names a shutdown; the detail does.
        session::Closed::EngineShutdown => (FailureReason::Unspecified, "engine shutting down"),
    }
}

// ---------------------------------------------------------------------------
// Wire types in, parsed types out
// ---------------------------------------------------------------------------

/// Parse a station from the wire, saying which field was wrong.
fn station_of(s: &usession::Station, field: &str) -> Result<station::Id, Status> {
    let call = Callsign::try_from(s.callsign.as_str())
        .map_err(|e| Status::invalid_argument(format!("{field}: {e}")))?;
    let ssid = u8::try_from(s.ssid)
        .ok()
        .and_then(|n| Ssid::try_from(n).ok())
        .ok_or_else(|| Status::invalid_argument(format!("{field}: SSID {} is not 0-15", s.ssid)))?;
    Ok(station::Id::new(call, ssid))
}

fn wire_station(id: &station::Id) -> usession::Station {
    usession::Station {
        callsign: id.callsign().to_string(),
        ssid: u32::from(id.ssid().get()),
    }
}

/// An address on the wire.  `Any` names nothing and is not sent as
/// an address; a listener's `Any` is an unset field.
fn wire_address(address: &Address) -> usession::Address {
    usession::Address {
        address: match address {
            Address::Station(id) => Some(usession::address::Address::Station(wire_station(id))),
            Address::X121(x) => Some(usession::address::Address::X121(usession::X121 {
                address: x.digits(),
            })),
            Address::Any => None,
        },
    }
}

/// A listener's address as `Status` reports it: unset for `Any`.
fn wire_listen_address(address: &Address) -> Option<usession::Address> {
    match address {
        Address::Any => None,
        named => Some(wire_address(named)),
    }
}

/// Parse a HAM-64 address from the wire, saying which field was wrong.
fn ham_of(address: Option<&usession::HamAddress>, field: &str) -> Result<HamAddr, Status> {
    let address = address.ok_or_else(|| Status::invalid_argument(format!("no {field}")))?;
    HamAddr::try_from_callsign(&address.address)
        .map_err(|e| Status::invalid_argument(format!("{field}: {e}")))
}

/// A datagram heard, as the wire has it.
fn wire_message(switch: &switch::Handle, d: crate::datagram::Datagram) -> Message {
    let addressing = match d.addressing {
        crate::datagram::Addressing::Ax25 { src, dst, via, pid } => {
            usession::message::Addressing::Ax25(usession::Ax25Datagram {
                src: Some(wire_station(&src)),
                dst: Some(wire_station(&dst)),
                via: via.iter().map(wire_station).collect(),
                pid: Some(u32::from(pid.to_byte())),
            })
        }
        crate::datagram::Addressing::Arngll { src, dst, relay } => {
            usession::message::Addressing::Arngll(usession::ArngllDatagram {
                src: Some(usession::HamAddress {
                    address: src.to_callsign(),
                }),
                dst: Some(usession::HamAddress {
                    address: dst.to_callsign(),
                }),
                relay: relay.map(|(relay, _)| usession::HamAddress {
                    address: relay.to_callsign(),
                }),
                direction: relay.map_or(usession::Direction::Unspecified, |(_, direction)| {
                    match direction {
                        protocol::arngll::Direction::Inbound => usession::Direction::Inbound,
                        protocol::arngll::Direction::Outbound => usession::Direction::Outbound,
                    }
                }) as i32,
            })
        }
    };
    Message {
        port: switch.port_name(d.port),
        addressing: Some(addressing),
        payload: d.payload.to_vec(),
        at_unix_ms: d.at_unix_ms,
    }
}

/// A monitor event, as the wire has it.
fn wire_event(switch: &switch::Handle, event: crate::monitor::Event) -> usession::Event {
    let event = match event {
        crate::monitor::Event::Frame(f) => {
            usession::event::Event::Frame(usession::MonitoredFrame {
                port: switch.port_name(f.port),
                src: f.src.as_ref().map(wire_station),
                dst: f.dst.as_ref().map(wire_station),
                via: f.via.iter().map(wire_station).collect(),
                frame: f.raw.to_vec(),
                at_unix_ms: f.at_unix_ms,
                transmitted: f.transmitted,
                protocol: wire_frame_protocol(f.protocol) as i32,
            })
        }
        crate::monitor::Event::Heard(h) => usession::event::Event::Heard(usession::Heard {
            station: Some(wire_station(&h.station)),
            port: switch.port_name(h.port),
            at_unix_ms: h.at_unix_ms,
            digipeated: h.digipeated,
        }),
    };
    usession::Event { event: Some(event) }
}

/// Parse an X.121 address from the wire, saying which field was wrong.
fn x121_of(x: &usession::X121, field: &str) -> Result<RoseAddress, Status> {
    RoseAddress::parse_str(&x.address)
        .map_err(|e| Status::invalid_argument(format!("{field}: {e}")))
}

/// What a monitored frame belongs to, on the wire.
fn wire_frame_protocol(protocol: crate::monitor::Protocol) -> usession::FrameProtocol {
    match protocol {
        crate::monitor::Protocol::Ax25 => usession::FrameProtocol::Ax25,
        crate::monitor::Protocol::Netrom => usession::FrameProtocol::Netrom,
        crate::monitor::Protocol::Rose => usession::FrameProtocol::Rose,
        crate::monitor::Protocol::Arngll => usession::FrameProtocol::Arngll,
    }
}

/// The protocol a listener's kind is on the wire.
fn wire_protocol(kind: Kind) -> usession::Protocol {
    match kind {
        Kind::Ax25 => usession::Protocol::Ax25,
        Kind::Netrom => usession::Protocol::Netrom,
        Kind::Inp3 => usession::Protocol::Inp3,
        Kind::Rose => usession::Protocol::Rose,
    }
}

/// A circuit that could not be opened: the stream says why, and ends.
fn refused(
    reason: FailureReason,
    detail: impl Into<String>,
) -> Result<Response<CircuitStream>, Status> {
    Ok(Response::new(
        Box::pin(tokio_stream::once(Ok(failed(reason, detail)))) as CircuitStream,
    ))
}

fn failed(reason: FailureReason, detail: impl Into<String>) -> FromEngine {
    FromEngine {
        message: Some(usession::from_engine::Message::Failed(Failed {
            reason: reason as i32,
            detail: detail.into(),
        })),
    }
}

/// One message from a circuit, as the far end should see it.
fn from_engine(received: Received) -> FromEngine {
    match received {
        // Connected is answered with Established by the handler, which
        // knows the addresses; it never reaches here.
        Received::Connected => FromEngine { message: None },
        Received::Data { data, .. } => FromEngine {
            message: Some(usession::from_engine::Message::Data(data.to_vec())),
        },
        Received::Reset(why) => FromEngine {
            message: Some(usession::from_engine::Message::Reset(usession::Reset {
                reason: match why {
                    session::Reset::Remote => usession::ResetReason::Remote,
                } as i32,
                detail: String::new(),
            })),
        },
        Received::Closed(why) => FromEngine {
            message: Some(usession::from_engine::Message::Close(usession::Close {
                reason: match why {
                    session::Closed::Normal => usession::CloseReason::Normal,
                    session::Closed::Timeout => usession::CloseReason::Timeout,
                    session::Closed::LinkFailure | session::Closed::NoRoute => {
                        usession::CloseReason::LinkFailure
                    }
                    session::Closed::AlreadyLinked
                    | session::Closed::InternodeLink
                    | session::Closed::Busy => usession::CloseReason::RemoteBusy,
                    session::Closed::EngineShutdown => usession::CloseReason::EngineShutdown,
                } as i32,
                detail: String::new(),
            })),
        },
    }
}

// ---------------------------------------------------------------------------
// Serving a circuit
// ---------------------------------------------------------------------------

/// Pump a client's request stream into the link until either ends.
///
/// Writes block while the link's transmit window is full.  That wait
/// is the point: it is felt by the client as its stream not being
/// read, and by the peer as us not sending.  It happens on a blocking
/// thread because the wait is a real one and the runtime must not
/// serve it.
fn pump_into_link<S>(mut requests: S, writer: session::Writer) -> tokio::task::JoinHandle<()>
where
    S: Stream<Item = Result<FromClient, Status>> + Send + Unpin + 'static,
{
    tokio::spawn(async move {
        while let Some(item) = requests.next().await {
            match item {
                Ok(FromClient::Data(data)) => {
                    let writer = writer.clone();
                    let sent =
                        tokio::task::spawn_blocking(move || writer.send(Pid::NoLayer3, data)).await;
                    match sent {
                        Ok(Ok(())) => {}
                        // The link is gone, or the blocking thread was
                        // taken down with the runtime.  Either way there
                        // is nowhere left to put the data.
                        Ok(Err(_)) | Err(_) => break,
                    }
                }
                // The client is done with the circuit and says so
                // before it ends its stream.  The link comes down now;
                // the stream is held open until the client ends it,
                // since dropping it would reset the RPC before the
                // client hears Close.
                Ok(FromClient::Done) => {
                    let writer = writer.clone();
                    let _ = tokio::task::spawn_blocking(move || writer.disconnect()).await;
                    while requests.next().await.is_some() {}
                    return;
                }
                Err(_) => break,
            }
        }
        // The client stopped sending: it is done with the circuit.
        let _ = tokio::task::spawn_blocking(move || writer.disconnect()).await;
    })
}

/// A circuit's place in the engine, held for as long as its stream
/// lives.
///
/// The response stream owns it, so the circuit leaves `Status` and
/// its pump stops when the stream ends, however it ends: a Close from
/// the link, or the client going away, which drops the stream where
/// it waits and runs nothing after.
struct Circuit {
    engine: Arc<Inner>,
    id: u64,
    pump: tokio::task::JoinHandle<()>,
}

impl Circuit {
    /// Put `live` in the table under `id`, paired with the pump that
    /// feeds its link, until this is dropped.
    fn open(engine: Arc<Inner>, id: u64, live: Live, pump: tokio::task::JoinHandle<()>) -> Self {
        engine.lock_circuits().insert(id, live);
        Circuit { engine, id, pump }
    }
}

impl Drop for Circuit {
    fn drop(&mut self) {
        self.pump.abort();
        self.engine.lock_circuits().remove(&self.id);
    }
}

/// The response stream for a circuit that is already up.
///
/// Pulls straight from the session, with nothing buffered in between,
/// so that a client which stops reading stops the radio.
fn circuit_stream(
    established: FromEngine,
    mut reader: session::Reader,
    circuit: Circuit,
) -> CircuitStream {
    Box::pin(async_stream::stream! {
        let _circuit = circuit;
        yield Ok(established);
        while let Some(message) = reader.recv().await {
            let out = from_engine(message);
            let ends = matches!(
                out.message,
                Some(usession::from_engine::Message::Close(_))
            );
            if out.message.is_some() {
                yield Ok(out);
            }
            if ends {
                break;
            }
        }
    })
}

/// The status of a send the port refused, and why.
fn not_sent(refused: crate::security::NotSent) -> Status {
    use crate::security::NotSent;
    let message = refused.to_string();
    match refused {
        NotSent::NoKey(_) => Status::failed_precondition(message),
        NotSent::Seal(_) => Status::invalid_argument(message),
        NotSent::Exhausted => Status::resource_exhausted(message),
        NotSent::Storage(_) => Status::unavailable(message),
    }
}

// ---------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------

impl Service {
    /// Send an ARNGLL data frame as `info` has it on `mac`'s port,
    /// sealed when the port is secured.  One to a station asks for a
    /// MAC-level acknowledgment and goes again, sealed anew, the port's
    /// `retries` times while none comes within its `ack_timeout`;
    /// unanswered after that, the send fails as unavailable.  Broadcast
    /// and multicast go once and are not acknowledged.
    async fn send_arngll(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
    ) -> Result<Response<SendMsgReply>, Status> {
        let policy = mac.arngll();
        let sealed = || mac.arngll_frame(info, payload).map_err(not_sent);
        let dst = info.dst();
        if !info.ack_requested() {
            self.switch.transmit_on_port(port_id, sealed()?);
            return Ok(Response::new(SendMsgReply {
                acknowledged: false,
                tries: 1,
            }));
        }
        let tries = u32::from(policy.retries) + 1;
        for attempt in 1..=tries {
            let frame = sealed()?;
            let crc = protocol::arngll::relay::acknowledgment(&frame);
            let awaited = self.switch.acks().expect(port_id, crc);
            self.switch.transmit_on_port(port_id, frame);
            match tokio::time::timeout(policy.ack_timeout, awaited).await {
                Ok(Ok(from)) => {
                    info!(port = %port_id, to = %dst.to_callsign(), from = %from.to_callsign(),
                        tries = attempt, "ARNGLL: acknowledged");
                    return Ok(Response::new(SendMsgReply {
                        acknowledged: true,
                        tries: attempt,
                    }));
                }
                Ok(Err(_)) | Err(_) => {
                    self.switch.acks().forget(port_id, crc);
                    debug!(port = %port_id, to = %dst.to_callsign(), attempt, "ARNGLL: no acknowledgment");
                }
            }
        }
        crate::metrics::record_frame_dropped("arngll_unacknowledged");
        Err(Status::unavailable(format!(
            "no acknowledgment from {} after {tries} tries",
            dst.to_callsign()
        )))
    }
}

#[tonic::async_trait]
impl Sessions for Service {
    async fn listen(
        &self,
        request: Request<ListenRequest>,
    ) -> Result<Response<ListenReply>, Status> {
        let connection = connection_of(&request)?;
        let request = request.into_inner();
        let backlog = request
            .backlog
            .and_then(|n| usize::try_from(n).ok())
            .and_then(NonZeroUsize::new)
            .unwrap_or(DEFAULT_BACKLOG);
        let Some(what) = request.listen else {
            return Err(Status::invalid_argument("listen names no protocol"));
        };

        let station_or_any = |station: Option<&usession::Station>| -> Result<Address, Status> {
            Ok(match station {
                Some(s) => Address::Station(station_of(s, "station")?),
                None => Address::Any,
            })
        };
        let mut advertise = Vec::new();
        let (kind, address, ports) = match what {
            usession::listen_request::Listen::Ax25(ax25) => {
                let ports = ax25
                    .ports
                    .iter()
                    .map(|p| port_named(&self.switch, p))
                    .collect::<Result<Vec<_>, _>>()?;
                (
                    Kind::Ax25,
                    station_or_any(ax25.station.as_ref())?,
                    Ports::named(ports),
                )
            }
            usession::listen_request::Listen::Netrom(netrom) => {
                let address = station_or_any(netrom.station.as_ref())?;
                advertise = self.advertisements(&address, &netrom.advertise)?;
                (Kind::Netrom, address, Ports::Every)
            }
            usession::listen_request::Listen::Inp3(inp3) => {
                let address = station_or_any(inp3.station.as_ref())?;
                advertise = self.advertisements(&address, &inp3.advertise)?;
                (Kind::Inp3, address, Ports::Every)
            }
            usession::listen_request::Listen::Rose(rose) => {
                let address = match rose.address.as_ref() {
                    Some(x) => Address::X121(x121_of(x, "address")?),
                    None => Address::Any,
                };
                (Kind::Rose, address, Ports::Every)
            }
            usession::listen_request::Listen::Telnet(_)
            | usession::listen_request::Listen::Ssh(_) => {
                return Err(Status::unimplemented(
                    "ukza speaks the radio protocols; telnet and SSH are usrv's to serve",
                ));
            }
        };

        // A listen is a client saying what it serves, so it is
        // answered against what this engine runs and what it already
        // has: a protocol the node does not do cannot be served, and
        // a link that is up and waiting for such a service is offered
        // it now rather than at whatever it says next.
        match kind {
            Kind::Netrom | Kind::Inp3 if self.router.is_none() => {
                return Err(Status::unimplemented(
                    "this engine does not do NET/ROM: no router is configured",
                ));
            }
            Kind::Rose if self.rose.is_none() => {
                return Err(Status::unimplemented(
                    "this engine does not do ROSE: no ROSE is configured",
                ));
            }
            _ => {}
        }

        let (id, calls) = self
            .switch
            .listeners()
            .register(kind, address, ports, backlog);
        let key = id.0;
        if let Some(router) = &self.router {
            for (callsign, alias, quality) in &advertise {
                router.advertise(*callsign, *alias, *quality);
            }
        }
        if kind == Kind::Ax25 {
            self.switch.offer_links_again();
        }
        let advertised = advertise.iter().map(|(c, _, _)| *c).collect();
        self.lock_listeners().insert(
            (connection, key),
            ListenerEntry {
                id,
                calls,
                advertised,
            },
        );
        info!(
            connection = connection.0,
            listener = key,
            address = ?address,
            "listening"
        );
        Ok(Response::new(ListenReply { listener: key }))
    }

    async fn close_listener(
        &self,
        request: Request<CloseListenerRequest>,
    ) -> Result<Response<CloseListenerReply>, Status> {
        let connection = connection_of(&request)?;
        let key = request.into_inner().listener;
        let entry = self.lock_listeners().remove(&(connection, key));
        match entry {
            Some(entry) => {
                self.switch.listeners().remove(entry.id);
                self.withdraw(&entry);
                info!(listener = key, "listener closed");
                Ok(Response::new(CloseListenerReply {}))
            }
            None => Err(Status::not_found(format!("no such listener: {key}"))),
        }
    }

    type AcceptStream = CircuitStream;

    async fn accept(
        &self,
        request: Request<Streaming<Inbound>>,
    ) -> Result<Response<Self::AcceptStream>, Status> {
        let connection = connection_of(&request)?;
        let mut requests = request.into_inner();

        // The first message names the listener to take a call from.
        let first = requests
            .next()
            .await
            .transpose()?
            .and_then(|m| m.message)
            .ok_or_else(|| Status::invalid_argument("accept sent no Take"))?;
        let usession::inbound::Message::Take(take) = first else {
            return Err(Status::invalid_argument("accept must begin with a Take"));
        };

        let calls = {
            let table = self.lock_listeners();
            match table.get(&(connection, take.listener)) {
                Some(entry) => entry.calls.clone(),
                None => {
                    return refused(
                        FailureReason::NoSuchListener,
                        format!("no such listener: {}", take.listener),
                    );
                }
            }
        };

        debug!(listener = take.listener, "waiting for a caller");
        // Wait for a caller, or for the client to stop waiting.  A
        // handler is not cancelled when its client gives the RPC up:
        // it runs on, and the give-up reaches it as the end of the
        // request stream, so that is watched here.  Nothing may come
        // on it before Established, so anything on it, its end
        // included, means this Accept is over, and the next call stays
        // where it is for the next Accept.  Taking is cancel-safe, so
        // giving it up here loses nothing.
        let call = tokio::select! {
            call = calls.take() => {
                call.ok_or_else(|| Status::unavailable("listener closed"))?
            }
            over = requests.next() => {
                debug!(listener = take.listener, "accept given up before a call came");
                return Err(match over {
                    Some(Ok(_)) => {
                        Status::failed_precondition("nothing may be sent before Established")
                    }
                    Some(Err(status)) => status,
                    None => Status::cancelled("accept given up"),
                });
            }
        };

        let circuit_id = self.next_circuit.fetch_add(1, Ordering::Relaxed);
        // Every call came over a link, so every one of them names the
        // port it arrived on; the client is told which.
        let port = Some(call.arrived_on());
        let (protocol, remote, local, user, session) = match call {
            listener::Incoming::Link { key, session, .. } => (
                usession::Protocol::Ax25,
                Address::Station(key.0),
                Address::Station(key.1),
                None,
                session,
            ),
            // The remote is the node that asked, and what it dialled
            // is ours.
            listener::Incoming::Circuit {
                node,
                user,
                dialled,
                by_inp3,
                session,
                ..
            } => {
                info!(%node, %user, %dialled, by_inp3, "circuit taken");
                (
                    if by_inp3 {
                        usession::Protocol::Inp3
                    } else {
                        usession::Protocol::Netrom
                    },
                    Address::Station(node),
                    Address::Station(dialled),
                    Some(user),
                    session,
                )
            }
            // A ROSE call: the calling node is the remote, what it
            // dialled is ours, and the operator is from the facilities.
            listener::Incoming::Rose {
                called,
                calling,
                user,
                session,
                ..
            } => {
                info!(%called, %calling, %user, "ROSE call taken");
                (
                    usession::Protocol::Rose,
                    Address::X121(calling),
                    Address::X121(called),
                    Some(user),
                    session,
                )
            }
        };
        let (mut reader, writer) = session.split();

        // The link is already up -- a call is offered only once it is
        // -- so consume the Connected it sent us and report the
        // addresses the client needs.
        match reader.recv().await {
            Some(Received::Connected) => {}
            Some(other) => {
                warn!(?other, "accepted a call that was already over");
                return Err(Status::unavailable("the caller is already gone"));
            }
            None => return Err(Status::unavailable("the caller is already gone")),
        }

        let established = FromEngine {
            message: Some(usession::from_engine::Message::Established(Established {
                circuit_id,
                protocol: protocol as i32,
                port: port.map(|p| self.switch.port_name(p)),
                remote: Some(wire_address(&remote)),
                // What they called, which is what the daemon resolves
                // the service from.
                local: Some(wire_address(&local)),
                user: user.as_ref().map(wire_station),
                authenticated: false,
            })),
        };

        let live = Live {
            protocol,
            remote,
            local,
            user,
            port,
            opened_unix_ms: crate::now_unix_ms(),
            inbound: true,
        };
        info!(
            circuit = circuit_id,
            ?remote,
            ?local,
            ?user,
            "call accepted"
        );

        let pump = pump_into_link(inbound_data(requests), writer);
        let circuit = Circuit::open(Arc::clone(&self.inner), circuit_id, live, pump);
        Ok(Response::new(circuit_stream(established, reader, circuit)))
    }

    type ConnectStream = CircuitStream;

    async fn connect(
        &self,
        request: Request<Streaming<Outbound>>,
    ) -> Result<Response<Self::ConnectStream>, Status> {
        let mut requests = request.into_inner();

        let first = requests
            .next()
            .await
            .transpose()?
            .and_then(|m| m.message)
            .ok_or_else(|| Status::invalid_argument("connect sent no address"))?;
        let usession::outbound::Message::Endpoint(endpoint) = first else {
            return Err(Status::invalid_argument(
                "connect must begin with an address",
            ));
        };
        let ax25 = match endpoint.endpoint {
            Some(usession::endpoint::Endpoint::Ax25(ax25)) => ax25,
            Some(usession::endpoint::Endpoint::Netrom(netrom)) => {
                return self.connect_netrom(netrom, requests).await;
            }
            Some(usession::endpoint::Endpoint::Rose(rose)) => {
                return self.connect_rose(rose, requests).await;
            }
            // The same circuit; whose word the route is, the router says.
            Some(usession::endpoint::Endpoint::Inp3(inp3)) => {
                return self
                    .connect_netrom(
                        usession::NetromEndpoint {
                            dst: inp3.dst,
                            user: inp3.user,
                        },
                        requests,
                    )
                    .await;
            }
            None => return Err(Status::invalid_argument("address names no protocol")),
        };

        let dst = station_of(
            ax25.dst
                .as_ref()
                .ok_or_else(|| Status::invalid_argument("no station called"))?,
            "dst",
        )?;
        let src = station_of(
            ax25.src
                .as_ref()
                .ok_or_else(|| Status::invalid_argument("no source address"))?,
            "src",
        )?;
        let named = match ax25.port.as_deref() {
            None => None,
            Some(name) => match self.switch.port_named(name) {
                Some(id) => Some(id),
                None => {
                    return refused(FailureReason::NoSuchPort, format!("no port named {name:?}"));
                }
            },
        };
        // The source is an address of this station, or, on a port the
        // call names, an operator's callsign the call is placed for.
        let local = match (self.switch.identity(src, named), named) {
            (Some(ours), _) => ours,
            (None, Some(port)) => match self.switch.operator(src, port) {
                Some(operator) => operator,
                None => return refused(FailureReason::NoSuchPort, format!("no port {port}")),
            },
            // A call to an address we answer at is served over the
            // loopback, where there is no port for a source to belong
            // to.  It is placed for whoever asked, under their own
            // callsign, which is what the far end wants to know.
            (None, None)
                if self
                    .switch
                    .answers_at(&crate::listener::Address::Station(dst)) =>
            {
                crate::switch::Identity::on_loopback(src)
            }
            (None, None) => {
                return refused(
                    FailureReason::NoSuchPort,
                    format!("no port answers to {src}"),
                );
            }
        };
        let port_id = local.port();

        let via = ax25
            .via
            .iter()
            .map(|v| station_of(v, "via"))
            .collect::<Result<std::vec::Vec<_>, _>>()?;
        let session = match self.switch.call(dst, local, via) {
            Ok(session) => session,
            Err(why) => {
                let detail = match why {
                    switch::CallRefused::AtCapacity => "no room for another link".to_string(),
                };
                return refused(FailureReason::EngineFull, detail);
            }
        };

        let (mut reader, writer) = session.split();
        // The link thread sends SABM as it starts; wait for the answer.
        match reader.recv().await {
            Some(Received::Connected) => {}
            Some(Received::Closed(why)) => {
                let (reason, detail) = failure_of(why);
                return Ok(Response::new(
                    Box::pin(tokio_stream::once(Ok(failed(reason, detail)))) as CircuitStream,
                ));
            }
            Some(Received::Data { .. } | Received::Reset(_)) | None => {
                // The link went away before answering.  FailureReason
                // has no word for that -- see ukza-7fy -- and guessing
                // between "refused" and "timed out" would tell the
                // operator something we do not know.
                return refused(
                    FailureReason::Unspecified,
                    "the link ended before it came up",
                );
            }
        }

        let circuit_id = self.next_circuit.fetch_add(1, Ordering::Relaxed);
        let established = FromEngine {
            message: Some(usession::from_engine::Message::Established(Established {
                circuit_id,
                protocol: usession::Protocol::Ax25 as i32,
                port: Some(self.switch.port_name(port_id)),
                remote: Some(wire_address(&Address::Station(dst))),
                local: Some(wire_address(&Address::Station(src))),
                user: None,
                authenticated: false,
            })),
        };
        let live = Live {
            protocol: usession::Protocol::Ax25,
            remote: Address::Station(dst),
            local: Address::Station(src),
            user: None,
            port: Some(port_id),
            opened_unix_ms: crate::now_unix_ms(),
            inbound: false,
        };
        info!(circuit = circuit_id, remote = %dst, local = %src, "call placed");

        let pump = pump_into_link(outbound_data(requests), writer);
        let circuit = Circuit::open(Arc::clone(&self.inner), circuit_id, live, pump);
        Ok(Response::new(circuit_stream(established, reader, circuit)))
    }

    async fn ports(&self, _: Request<PortsRequest>) -> Result<Response<PortsReply>, Status> {
        Ok(Response::new(PortsReply {
            ports: self
                .switch
                .port_list()
                .into_iter()
                .map(|p| Port {
                    name: p.name,
                    station: Some(wire_station(&p.station)),
                    modem: p.modem,
                    channel: p.channel,
                })
                .collect(),
        }))
    }

    async fn status(&self, _: Request<StatusRequest>) -> Result<Response<StatusReply>, Status> {
        let table = self.switch.listeners();
        let listeners = self
            .lock_listeners()
            .values()
            .filter_map(|e| {
                let described = table.describe(e.id)?;
                Some(ListenerStatus {
                    listener: e.id.0,
                    protocol: wire_protocol(described.kind) as i32,
                    address: wire_listen_address(&described.address),
                    ports: described
                        .ports
                        .iter()
                        .map(|p| self.switch.port_name(p))
                        .collect(),
                    backlog: described.backlog.get() as u32,
                    pending: e.calls.waiting() as u32,
                })
            })
            .collect();
        let circuits = self
            .lock_circuits()
            .iter()
            .map(|(id, live)| CircuitStatus {
                circuit_id: *id,
                protocol: live.protocol as i32,
                remote: Some(wire_address(&live.remote)),
                local: Some(wire_address(&live.local)),
                port: live.port.map(|p| self.switch.port_name(p)),
                opened_unix_ms: live.opened_unix_ms,
                inbound: live.inbound,
                user: live.user.as_ref().map(wire_station),
            })
            .collect();
        Ok(Response::new(StatusReply {
            listeners,
            circuits,
        }))
    }

    // The rest of the interface is declared but not served yet.  An
    // honest Unimplemented is worth more to the caller than an empty
    // reply that reads as "nothing heard" or "no routes".

    async fn send_msg(
        &self,
        request: Request<SendMsgRequest>,
    ) -> Result<Response<SendMsgReply>, Status> {
        let request = request.into_inner();
        let port_id = port_named(&self.switch, &request.port)?;
        let Some(mac) = self.switch.mac(port_id) else {
            return Err(Status::not_found(format!("no port {}", request.port)));
        };
        let frame: Bytes = match request.addressing {
            Some(usession::send_msg_request::Addressing::Ax25(ax25)) => {
                let src = station_of(
                    ax25.src
                        .as_ref()
                        .ok_or_else(|| Status::invalid_argument("no source"))?,
                    "src",
                )?;
                // The source must be an address of the port, as a
                // call's must: this station sends as nobody else.
                if self.switch.identity(src, Some(port_id)).is_none() {
                    return Err(Status::invalid_argument(format!(
                        "{src} is not an address of port {}",
                        request.port
                    )));
                }
                let dst = station_of(
                    ax25.dst
                        .as_ref()
                        .ok_or_else(|| Status::invalid_argument("no destination"))?,
                    "dst",
                )?;
                let via = ax25
                    .via
                    .iter()
                    .map(|s| station_of(s, "via"))
                    .collect::<Result<Vec<_>, _>>()?;
                // Unset is no layer 3: text, APRS.
                let pid = match ax25.pid {
                    None => Pid::NoLayer3,
                    Some(byte) => Pid::from_byte(u8::try_from(byte).map_err(|_| {
                        Status::invalid_argument(format!("PID {byte} is not a byte"))
                    })?),
                };
                protocol::ax25::Frame::ui(dst, src, &via, pid, &request.payload)
                    .encode()
                    .into()
            }
            Some(usession::send_msg_request::Addressing::Arngll(arngll)) => {
                let src = ham_of(arngll.src.as_ref(), "src")?;
                if !mac.hamaddrs().contains(&src) {
                    return Err(Status::invalid_argument(format!(
                        "{} is not a HAM-64 address of port {}",
                        src.to_callsign(),
                        request.port
                    )));
                }
                let dst = ham_of(arngll.dst.as_ref(), "dst")?;
                let relay = arngll
                    .relay
                    .as_ref()
                    .map(|relay| ham_of(Some(relay), "relay"))
                    .transpose()?
                    .map(|relay| (relay, protocol::arngll::Direction::Inbound));
                // Unset asks one station for an acknowledgment, and
                // all stations for none.
                let ack = request.ack.unwrap_or(dst.is_unicast());
                let info =
                    protocol::arngll::FrameInfo::data(dst, src, relay).with_ack_requested(ack);
                return self
                    .send_arngll(port_id, mac, &info, &request.payload)
                    .await;
            }
            None => return Err(Status::invalid_argument("no addressing")),
        };
        self.switch.transmit_on_port(port_id, frame);
        Ok(Response::new(SendMsgReply {
            acknowledged: false,
            tries: 1,
        }))
    }

    type RecvMsgStream = Pin<Box<dyn Stream<Item = Result<Message, Status>> + Send>>;

    async fn recv_msg(
        &self,
        request: Request<RecvMsgRequest>,
    ) -> Result<Response<Self::RecvMsgStream>, Status> {
        let request = request.into_inner();
        let protocols = request
            .protocols
            .iter()
            .map(|&p| match usession::Datagram::try_from(p) {
                Ok(usession::Datagram::Ax25Ui) => Ok(crate::datagram::Protocol::Ax25Ui),
                Ok(usession::Datagram::Arngll) => Ok(crate::datagram::Protocol::Arngll),
                Ok(usession::Datagram::Unspecified) | Err(_) => Err(Status::invalid_argument(
                    format!("{p} is not a datagram protocol"),
                )),
            })
            .collect::<Result<_, _>>()?;
        let ports = request
            .ports
            .iter()
            .map(|p| port_named(&self.switch, p))
            .collect::<Result<Vec<_>, _>>()?;
        let switch = self.switch.clone();
        let heard = self.switch.datagrams().subscribe(crate::datagram::Filter {
            protocols,
            ports: Ports::named(ports),
        });
        let stream = tokio_stream::wrappers::ReceiverStream::new(heard)
            .map(move |d| Ok(wire_message(&switch, d)));
        Ok(Response::new(Box::pin(stream)))
    }

    type MonitorStream = Pin<Box<dyn Stream<Item = Result<usession::Event, Status>> + Send>>;

    async fn monitor(
        &self,
        request: Request<usession::MonitorRequest>,
    ) -> Result<Response<Self::MonitorStream>, Status> {
        let request = request.into_inner();
        let ports = request
            .ports
            .iter()
            .map(|p| port_named(&self.switch, p))
            .collect::<Result<Vec<_>, _>>()?;
        let protocols = request
            .protocols
            .iter()
            .map(|&p| match usession::FrameProtocol::try_from(p) {
                Ok(usession::FrameProtocol::Ax25) => Ok(crate::monitor::Protocol::Ax25),
                Ok(usession::FrameProtocol::Netrom) => Ok(crate::monitor::Protocol::Netrom),
                Ok(usession::FrameProtocol::Rose) => Ok(crate::monitor::Protocol::Rose),
                Ok(usession::FrameProtocol::Arngll) => Ok(crate::monitor::Protocol::Arngll),
                Ok(usession::FrameProtocol::Unspecified) | Err(_) => Err(Status::invalid_argument(
                    format!("{p} is not a frame protocol"),
                )),
            })
            .collect::<Result<_, _>>()?;
        let stations = request
            .stations
            .iter()
            .map(|s| station_of(s, "stations"))
            .collect::<Result<_, _>>()?;
        let switch = self.switch.clone();
        let watching = self.switch.monitor().subscribe(crate::monitor::Filter {
            heard: request.heard,
            frames: request.frames,
            ports: Ports::named(ports),
            protocols,
            stations,
        });
        let stream = tokio_stream::wrappers::ReceiverStream::new(watching)
            .map(move |e| Ok(wire_event(&switch, e)));
        Ok(Response::new(Box::pin(stream)))
    }

    async fn routes(&self, _: Request<RoutesRequest>) -> Result<Response<RoutesReply>, Status> {
        let Some(router) = &self.router else {
            return Err(Status::unimplemented("this node does no NET/ROM"));
        };
        let table = router
            .routes()
            .await
            .map_err(|router::NoRouter| Status::unavailable("the router is gone"))?;
        Ok(Response::new(RoutesReply {
            destinations: table
                .destinations
                .into_iter()
                .map(|d| {
                    let (obsolescence, hops, rtt_ms) = match d.word {
                        router::Word::Netrom { obsolescence } => (obsolescence, None, None),
                        router::Word::Inp3 { hops, time } => {
                            (0, Some(u32::from(hops)), Some(u32::from(time.ticks()) * 10))
                        }
                    };
                    usession::Destination {
                        station: Some(wire_station(&d.station)),
                        alias: Some(usession::Alias {
                            alias: d.alias.to_string(),
                        }),
                        neighbour: Some(wire_station(&d.neighbour)),
                        quality: u32::from(d.quality.get()),
                        obsolescence: u32::from(obsolescence),
                        port: self.switch.port_name(d.port),
                        hops,
                        rtt_ms,
                    }
                })
                .collect(),
            neighbours: table
                .neighbours
                .into_iter()
                .map(|n| usession::Neighbour {
                    station: Some(wire_station(&n.station)),
                    port: self.switch.port_name(n.port),
                    quality: u32::from(n.quality.get()),
                    locked: n.locked,
                })
                .collect(),
        }))
    }
}

impl Service {
    /// A NET/ROM circuit to a node for an operator, through the router.
    async fn connect_netrom(
        &self,
        netrom: usession::NetromEndpoint,
        requests: Streaming<Outbound>,
    ) -> Result<Response<CircuitStream>, Status> {
        let Some(router) = &self.router else {
            return refused(FailureReason::NotSupported, "this node does no NET/ROM");
        };
        let dst = station_of(
            netrom
                .dst
                .as_ref()
                .ok_or_else(|| Status::invalid_argument("no node called"))?,
            "dst",
        )?;
        let user = station_of(
            netrom
                .user
                .as_ref()
                .ok_or_else(|| Status::invalid_argument("no user the circuit is for"))?,
            "user",
        )?;
        let (session, routed) = match router.connect(dst, user) {
            Ok(placed) => placed,
            Err(router::NoRouter) => {
                return refused(FailureReason::Unspecified, "the router is gone");
            }
        };
        let (mut reader, writer) = session.split();
        // The router sends the connect request; wait for the answer.
        match reader.recv().await {
            Some(Received::Connected) => {}
            Some(Received::Closed(why)) => {
                let (reason, detail) = failure_of(why);
                return Ok(Response::new(
                    Box::pin(tokio_stream::once(Ok(failed(reason, detail)))) as CircuitStream,
                ));
            }
            Some(Received::Data { .. } | Received::Reset(_)) | None => {
                return refused(
                    FailureReason::Unspecified,
                    "the circuit ended before it came up",
                );
            }
        }

        // Whose word the route was: the router said before it sent.
        let protocol = match routed.await {
            Ok(Some(router::Routing::Inp3)) => usession::Protocol::Inp3,
            _ => usession::Protocol::Netrom,
        };
        let circuit_id = self.next_circuit.fetch_add(1, Ordering::Relaxed);
        let established = FromEngine {
            message: Some(usession::from_engine::Message::Established(Established {
                circuit_id,
                protocol: protocol as i32,
                port: None,
                remote: Some(wire_address(&Address::Station(dst))),
                local: Some(wire_address(&Address::Station(user))),
                user: Some(wire_station(&user)),
                authenticated: false,
            })),
        };
        let live = Live {
            protocol,
            remote: Address::Station(dst),
            local: Address::Station(user),
            user: Some(user),
            port: None,
            opened_unix_ms: crate::now_unix_ms(),
            inbound: false,
        };
        info!(circuit = circuit_id, node = %dst, %user, ?protocol, "circuit placed");

        let pump = pump_into_link(outbound_data(requests), writer);
        let circuit = Circuit::open(Arc::clone(&self.inner), circuit_id, live, pump);
        Ok(Response::new(circuit_stream(established, reader, circuit)))
    }

    /// A ROSE virtual call to an X.121 address for an operator, through
    /// the ROSE thread.
    async fn connect_rose(
        &self,
        rose: usession::RoseEndpoint,
        requests: Streaming<Outbound>,
    ) -> Result<Response<CircuitStream>, Status> {
        let Some(thread) = &self.rose else {
            return refused(FailureReason::NotSupported, "this node does no ROSE");
        };
        let dst = x121_of(
            rose.dst
                .as_ref()
                .ok_or_else(|| Status::invalid_argument("no address called"))?,
            "dst",
        )?;
        let user = station_of(
            rose.user
                .as_ref()
                .ok_or_else(|| Status::invalid_argument("no user the call is for"))?,
            "user",
        )?;
        // Unset calls the operator's own callsign at the address.
        let called = rose
            .called
            .as_ref()
            .map(|called| station_of(called, "called"))
            .transpose()?
            .unwrap_or(user);
        let session = match thread.connect(dst, user, called) {
            Ok(placed) => placed,
            Err(rose::NoRose) => return refused(FailureReason::Unspecified, "ROSE is gone"),
        };
        let (mut reader, writer) = session.split();
        match reader.recv().await {
            Some(Received::Connected) => {}
            Some(Received::Closed(why)) => {
                let (reason, detail) = failure_of(why);
                return Ok(Response::new(
                    Box::pin(tokio_stream::once(Ok(failed(reason, detail)))) as CircuitStream,
                ));
            }
            Some(Received::Data { .. } | Received::Reset(_)) | None => {
                return refused(
                    FailureReason::Unspecified,
                    "the call ended before it came up",
                );
            }
        }
        let circuit_id = self.next_circuit.fetch_add(1, Ordering::Relaxed);
        let protocol = usession::Protocol::Rose;
        let established = FromEngine {
            message: Some(usession::from_engine::Message::Established(Established {
                circuit_id,
                protocol: protocol as i32,
                port: None,
                remote: Some(wire_address(&Address::X121(dst))),
                local: Some(wire_address(&Address::Station(user))),
                user: Some(wire_station(&user)),
                authenticated: false,
            })),
        };
        let live = Live {
            protocol,
            remote: Address::X121(dst),
            local: Address::Station(user),
            user: Some(user),
            port: None,
            opened_unix_ms: crate::now_unix_ms(),
            inbound: false,
        };
        info!(circuit = circuit_id, %dst, %user, "ROSE call placed");
        let pump = pump_into_link(outbound_data(requests), writer);
        let circuit = Circuit::open(Arc::clone(&self.inner), circuit_id, live, pump);
        Ok(Response::new(circuit_stream(established, reader, circuit)))
    }
}

/// A port name off the wire, as the switch knows it.
fn port_named(switch: &switch::Handle, name: &str) -> Result<port::Id, Status> {
    switch.port_named(name).ok_or_else(|| {
        let names: Vec<String> = switch.port_list().into_iter().map(|p| p.name).collect();
        Status::invalid_argument(format!(
            "there is no port named {name:?}; the ports are {}",
            names.join(", ")
        ))
    })
}

/// What a client's stream says to the link: data, or that the client
/// is done.
enum FromClient {
    Data(Bytes),
    Done,
}

/// The data messages of an accept stream, and the client's Disconnect
/// as `Done`.  The stream itself ends only when the client ends it.
fn inbound_data(
    requests: Streaming<Inbound>,
) -> impl Stream<Item = Result<FromClient, Status>> + Send + Unpin {
    Box::pin(requests.filter_map(|item| match item {
        Ok(Inbound {
            message: Some(usession::inbound::Message::Data(data)),
        }) => Some(Ok(FromClient::Data(Bytes::from(data)))),
        Ok(Inbound {
            message: Some(usession::inbound::Message::Disconnect(_)),
        }) => Some(Ok(FromClient::Done)),
        Ok(_) => None,
        Err(e) => Some(Err(e)),
    }))
}

/// The data messages of a connect stream, and the client's Disconnect
/// as `Done`, as `inbound_data` has them.
fn outbound_data(
    requests: Streaming<Outbound>,
) -> impl Stream<Item = Result<FromClient, Status>> + Send + Unpin {
    Box::pin(requests.filter_map(|item| match item {
        Ok(Outbound {
            message: Some(usession::outbound::Message::Data(data)),
        }) => Some(Ok(FromClient::Data(Bytes::from(data)))),
        Ok(Outbound {
            message: Some(usession::outbound::Message::Disconnect(_)),
        }) => Some(Ok(FromClient::Done)),
        Ok(_) => None,
        Err(e) => Some(Err(e)),
    }))
}

/// The session server, ready to be given its connections.
///
/// One place builds it so that what the tests measure is what the
/// daemon serves: the stream window is [`WINDOW`], not hyper's
/// default.  Its connections come from [`Service::incoming`], which
/// is what gives each request its [`Connection`].
fn server(service: Service) -> tonic::transport::server::Router {
    tonic::transport::Server::builder()
        .initial_stream_window_size(WINDOW)
        .add_service(usession::sessions_server::SessionsServer::new(service))
}

/// Serve the session interface on `addr` until the runtime stops,
/// answering with the address it bound.
///
/// Binds before returning, so that an address the engine cannot
/// listen on is the caller's to refuse to run with, and so that a
/// caller who asked for port 0 learns the one the kernel gave.
pub(crate) fn serve(
    runtime: &tokio::runtime::Handle,
    listen: &crate::listen::Listen,
    switch: switch::Handle,
    router: Option<router::Handle>,
    rose: Option<rose::Handle>,
    health: tonic_health::pb::health_server::HealthServer<
        impl tonic_health::pb::health_server::Health,
    >,
) -> std::io::Result<crate::listen::Listen> {
    let service = Service::new(switch, router, rose);
    let server = server(service.clone()).add_service(health);
    let bound = match listen {
        crate::listen::Listen::Tcp(addr) => {
            let listener = runtime.block_on(tokio::net::TcpListener::bind(addr))?;
            let bound = crate::listen::Listen::Tcp(listener.local_addr()?);
            let at = bound.to_string();
            let incoming =
                service.incoming(tokio_stream::wrappers::TcpListenerStream::new(listener));
            runtime.spawn(async move {
                info!(%at, "serving sessions");
                if let Err(e) = server.serve_with_incoming(incoming).await {
                    warn!(error = %e, "session server stopped");
                }
            });
            bound
        }
        crate::listen::Listen::Unix(path) => {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            let listener = runtime.block_on(async { tokio::net::UnixListener::bind(path) })?;
            let bound = crate::listen::Listen::Unix(path.clone());
            let at = bound.to_string();
            let incoming =
                service.incoming(tokio_stream::wrappers::UnixListenerStream::new(listener));
            runtime.spawn(async move {
                info!(%at, "serving sessions");
                if let Err(e) = server.serve_with_incoming(incoming).await {
                    warn!(error = %e, "session server stopped");
                }
            });
            bound
        }
    };
    debug!("session server spawned");
    Ok(bound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap as Map;
    use std::time::Duration;

    use protocol::ax25::frame::{
        ControlField, Final, Modulus, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
    };
    use protocol::ax25::state::{NegotiatedParams, WindowSize};
    use protocol::hamaddr::HamAddr;

    use usession::sessions_client::SessionsClient;

    const VHF: port::Id = port::num(1);

    /// Kilobyte messages the engine holds on the way to the link when
    /// the peer never acknowledges: the transmit window's four frames,
    /// the one the link holds after the window refused it, the
    /// session's request channel, and the one the pump is waiting to
    /// hand over.
    const ON_THE_WAY: usize = 4 + 1 + session::DOWN_CAPACITY + 1;

    fn id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    #[test]
    fn a_failure_has_a_detail_only_where_its_reason_does_not_say_it() {
        use session::Closed;
        assert_eq!(failure_of(Closed::NoRoute), (FailureReason::NoRoute, ""));
        assert_eq!(failure_of(Closed::Normal), (FailureReason::Refused, ""));
        assert_eq!(failure_of(Closed::Busy), (FailureReason::Busy, ""));
        assert_eq!(
            failure_of(Closed::AlreadyLinked),
            (FailureReason::AlreadyLinked, "")
        );
        assert_eq!(
            failure_of(Closed::LinkFailure),
            (FailureReason::NoRoute, "link failed")
        );
        assert_eq!(
            failure_of(Closed::Timeout),
            (FailureReason::Timeout, "no answer")
        );
        assert_eq!(
            failure_of(Closed::EngineShutdown),
            (FailureReason::Unspecified, "engine shutting down")
        );
    }

    #[test]
    fn a_station_crosses_the_wire_by_its_parts() {
        assert_eq!(
            wire_station(&id("NJ7P-15")),
            usession::Station {
                callsign: "NJ7P".into(),
                ssid: 15
            }
        );
        assert_eq!(
            wire_station(&id("NJ7P")),
            usession::Station {
                callsign: "NJ7P".into(),
                ssid: 0
            }
        );
        let back = station_of(
            &usession::Station {
                callsign: "NJ7P".into(),
                ssid: 15,
            },
            "dst",
        )
        .unwrap();
        assert_eq!(back, id("NJ7P-15"));
        let bad = station_of(
            &usession::Station {
                callsign: "NJ7P".into(),
                ssid: 16,
            },
            "dst",
        )
        .unwrap_err();
        assert_eq!(bad.code(), tonic::Code::InvalidArgument);
        assert_eq!(bad.message(), "dst: SSID 16 is not 0-15");
    }

    fn test_mac(tx: crossbeam_channel::Sender<Bytes>) -> Arc<port::Mac> {
        test_mac_of("NJ7P", tx)
    }

    fn test_mac_of(call: &str, tx: crossbeam_channel::Sender<Bytes>) -> Arc<port::Mac> {
        Arc::new(bare_mac_of(call, tx))
    }

    fn bare_mac_of(call: &str, tx: crossbeam_channel::Sender<Bytes>) -> port::Mac {
        port::Mac::new(
            "vhf".into(),
            "tw".into(),
            "2m".into(),
            id(call),
            vec![HamAddr::try_from_callsign(call).unwrap()],
            vec![id("RELAY")],
            None,
            NegotiatedParams::from_config(
                WindowSize::new(4, Modulus::Mod8).unwrap(),
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
                NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            ),
            std::num::NonZeroU32::new(1200).unwrap(),
            Duration::from_secs(600),
            Map::new(),
            tx,
        )
    }

    /// A running engine: a switch with one port, its management thread,
    /// and the session interface served on a port the OS chose.
    struct Engine {
        switch: switch::Handle,
        wire: crossbeam_channel::Receiver<Bytes>,
        address: String,
    }

    async fn engine() -> Engine {
        engine_with_mac(test_mac).await
    }

    /// An engine whose one port acknowledges ARNGLL as `policy` says.
    async fn arngll_engine(policy: crate::config::PortArngll) -> Engine {
        engine_with_mac(move |tx| Arc::new(bare_mac_of("NJ7P", tx).with_arngll(policy))).await
    }

    /// An engine whose one port, NJ7P, is secured as `security` says
    /// and acknowledges ARNGLL as `policy` says.
    async fn secured_engine(
        security: crate::config::ArngllSecurity,
        policy: crate::config::PortArngll,
    ) -> Engine {
        let security = crate::security::Port::start(security).unwrap();
        engine_with_mac(move |tx| {
            Arc::new(
                bare_mac_of("NJ7P", tx)
                    .with_arngll(policy)
                    .with_security(security),
            )
        })
        .await
    }

    async fn engine_with_mac(
        mac: impl FnOnce(crossbeam_channel::Sender<Bytes>) -> Arc<port::Mac>,
    ) -> Engine {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (wire_tx, wire) = crossbeam_channel::unbounded();
        let mut ports = Map::new();
        ports.insert(VHF, mac(wire_tx));
        let switch = switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx);

        let mgmt = switch.clone();
        std::thread::spawn(move || switch::run_management(mgmt_rx, mgmt));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let service = Service::new(switch.clone(), None, None);
        let server = server(service.clone());
        tokio::spawn(async move {
            server
                .serve_with_incoming(
                    service.incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
                )
                .await
        });

        Engine {
            switch,
            wire,
            address,
        }
    }

    /// An engine that does ROSE as `call` at `address`, reaching the
    /// given prefixes through the given neighbours on VHF.
    async fn rose_engine(call: &str, address: &str, routes: Vec<(&str, &str)>) -> Engine {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (wire_tx, wire) = crossbeam_channel::unbounded();
        let mut ports = Map::new();
        ports.insert(VHF, test_mac_of(call, wire_tx));
        let (tap_tx, tap_rx) = crossbeam_channel::bounded(1024);
        let switch =
            switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx).with_taps(switch::Taps {
                netrom: None,
                rose: Some(tap_tx),
            });
        let mgmt = switch.clone();
        std::thread::spawn(move || switch::run_management(mgmt_rx, mgmt));
        let mut table = protocol::rose::route::Routes::default();
        for (prefix, via) in routes {
            let padded = format!("{prefix:0<10}");
            table.add(
                protocol::rose::address::RoseAddress::parse_str(&padded).unwrap(),
                prefix.len() as u8,
                protocol::netrom::routing::Via {
                    id: id(via),
                    port: VHF,
                },
            );
        }
        let (rose, _thread) = crate::rose::start(crate::rose::Setup {
            switch: switch.clone(),
            address: protocol::rose::address::RoseAddress::parse_str(address).unwrap(),
            node: id(call),
            routes: table,
            params: protocol::rose::state::Params::default(),
            max_calls: protocol::rose::neighbour::MaxCalls::default(),
            tap: tap_rx,
        })
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let service = Service::new(switch.clone(), None, Some(rose));
        let server = server(service.clone());
        tokio::spawn(async move {
            server
                .serve_with_incoming(
                    service.incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
                )
                .await
        });
        Engine {
            switch,
            wire,
            address,
        }
    }

    /// An engine that does NET/ROM as `call`: its router broadcasts
    /// NODES every second, and its wire is what it sends.
    async fn netrom_engine(call: &str) -> Engine {
        netrom_engine_with(call, vec![], None).await
    }

    /// The same, with configured neighbours and INP3 as given.
    async fn netrom_engine_with(
        call: &str,
        routes: Vec<crate::config::StaticRoute>,
        inp3: Option<crate::config::Inp3Config>,
    ) -> Engine {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (wire_tx, wire) = crossbeam_channel::unbounded();
        let mut ports = Map::new();
        ports.insert(VHF, test_mac_of(call, wire_tx));
        let (tap_tx, tap_rx) = crossbeam_channel::bounded(1024);
        let switch =
            switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx).with_taps(switch::Taps {
                netrom: Some(tap_tx),
                rose: None,
            });
        let mgmt = switch.clone();
        std::thread::spawn(move || switch::run_management(mgmt_rx, mgmt));
        let (router, _thread) = crate::router::start(crate::router::Setup {
            switch: switch.clone(),
            node: id(call),
            alias: protocol::netrom::routing::Alias::BLANK,
            config: crate::config::NetromConfig {
                callsign: None,
                quality: Quality::new(200).unwrap(),
                broadcast_interval: Duration::from_secs(1),
                ttl: 7,
                min_quality: 10,
                max_destinations: 200,
                obsolescence_init: 6,
                window: protocol::netrom::transport::Window::new(4).unwrap(),
                paclen: 236,
                n2: 3,
                ack_delay: Duration::from_millis(200),
                routes,
                inp3,
            },
            ports: [(VHF, crate::config::PortNetrom::default())]
                .into_iter()
                .collect(),
            tap: tap_rx,
        })
        .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let service = Service::new(switch.clone(), Some(router), None);
        let server = server(service.clone());
        tokio::spawn(async move {
            server
                .serve_with_incoming(
                    service.incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
                )
                .await
        });

        Engine {
            switch,
            wire,
            address,
        }
    }

    /// Everything one engine sends, the other hears, both ways.  The
    /// wires are taken: a frame goes to one receiver, so a receiver
    /// left behind would swallow half of them.
    fn wire_together(a: &mut Engine, b: &mut Engine) {
        wire_together_losing(a, b, |_, _| false);
    }

    /// The same, but a frame `lose(nth, frame)` says is lost on the
    /// way from A to B (`nth` counts A's frames from zero).
    fn wire_together_losing(
        a: &mut Engine,
        b: &mut Engine,
        lose: impl Fn(usize, &protocol::ax25::Frame) -> bool + Send + 'static,
    ) {
        let a_wire = std::mem::replace(&mut a.wire, crossbeam_channel::never());
        let b_wire = std::mem::replace(&mut b.wire, crossbeam_channel::never());
        let to_b = b.switch.clone();
        std::thread::spawn(move || {
            for (nth, bytes) in a_wire.into_iter().enumerate() {
                // Read at v2.2, which is what two engines agree on.
                let parsed = protocol::ax25::Addressed::parse(&bytes)
                    .ok()
                    .and_then(|a| a.into_frame(Modulus::Mod128).ok());
                if let Some(frame) = parsed {
                    let lost = lose(nth, &frame);
                    tracing::debug!(
                        src = %frame.src_id(), dst = %frame.dst_id(), control = ?frame.control(),
                        pid = ?frame.pid(), len = frame.info().len(), lost, "wire"
                    );
                    if lost {
                        continue;
                    }
                }
                to_b.route_frame(VHF, &bytes);
            }
        });
        {
            let (from, to) = (b_wire, a.switch.clone());
            std::thread::spawn(move || {
                for bytes in from {
                    let parsed = protocol::ax25::Addressed::parse(&bytes)
                        .ok()
                        .and_then(|a| a.into_frame(Modulus::Mod128).ok());
                    if let Some(frame) = parsed {
                        tracing::debug!(
                            src = %frame.src_id(), dst = %frame.dst_id(), control = ?frame.control(),
                            pid = ?frame.pid(), len = frame.info().len(), "wire"
                        );
                    }
                    to.route_frame(VHF, &bytes);
                }
            });
        }
    }

    async fn client(engine: &Engine) -> SessionsClient<tonic::transport::Channel> {
        // The server is coming up on another task; give it a moment.
        for _ in 0..50 {
            if let Ok(channel) = tonic::transport::Endpoint::from_shared(engine.address.clone())
                .unwrap()
                .connect()
                .await
            {
                return SessionsClient::new(channel);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("session server never came up");
    }

    fn ax25_listen(call: &str) -> ListenRequest {
        ListenRequest {
            listen: Some(usession::listen_request::Listen::Ax25(
                usession::Ax25Listen {
                    station: Some(usession::Station {
                        callsign: call.into(),
                        ssid: 0,
                    }),
                    ports: vec![],
                },
            )),
            backlog: None,
        }
    }

    /// The caller's first text frame, which is what makes its session.
    fn first_text(dst: &str, src: &str, modulus: Modulus) -> Vec<u8> {
        protocol::ax25::Frame::command_i(
            id(dst),
            id(src),
            Seq::zero(modulus),
            Seq::zero(modulus),
            Poll::NoPoll,
            Pid::NoLayer3,
            b"hello",
        )
        .encode()
    }

    /// Read the caller's first text off an accepted circuit.
    async fn read_hello(circuit: &mut tonic::Streaming<usession::FromEngine>) {
        let hello = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("the caller's text should arrive")
            .unwrap()
            .expect("data");
        assert_eq!(
            hello.message,
            Some(usession::from_engine::Message::Data(b"hello".to_vec()))
        );
    }

    fn sabm() -> Vec<u8> {
        protocol::ax25::Frame::command_u(id("NJ7P"), id("N7LEM"), UnnumberedKind::Sabm, Poll::Poll)
            .encode()
    }

    /// Wait for a frame of the given control shape, discarding others.
    fn wait_for(
        wire: &crossbeam_channel::Receiver<Bytes>,
        want: impl Fn(&protocol::ax25::Frame) -> bool,
    ) -> protocol::ax25::Frame {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            match wire.recv_timeout(Duration::from_millis(200)) {
                Ok(raw) => {
                    let frame = protocol::ax25::Frame::parse(&raw).expect("valid AX.25");
                    if want(&frame) {
                        return frame;
                    }
                }
                Err(_) => continue,
            }
        }
        panic!("the frame never came");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_listener_is_registered_and_can_be_closed() {
        let engine = engine().await;
        let mut client = client(&engine).await;

        let reply = client
            .listen(ax25_listen("NJ7P"))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(engine.switch.listeners().len(), 1);

        let status = client.status(StatusRequest {}).await.unwrap().into_inner();
        assert_eq!(status.listeners.len(), 1);
        assert_eq!(status.listeners[0].listener, reply.listener);

        client
            .close_listener(CloseListenerRequest {
                listener: reply.listener,
            })
            .await
            .unwrap();
        assert_eq!(engine.switch.listeners().len(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_to_a_registered_callsign_is_accepted_and_moves_data() {
        let engine = engine().await;
        let mut client = client(&engine).await;

        let listener = client
            .listen(ax25_listen("NJ7P"))
            .await
            .unwrap()
            .into_inner()
            .listener;

        // A station calls us.  Accept does not return until there is a
        // call to return, so the call has to be placed first; it waits
        // in the listener's backlog until someone takes it.
        engine.switch.route_frame(VHF, &sabm());

        let ua = wait_for(&engine.wire, |f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            )
        });
        assert_eq!(ua.dst_id(), &id("N7LEM"), "the UA answers the caller");
        engine
            .switch
            .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));

        let (to_engine, from_client) = tokio::sync::mpsc::channel(4);
        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener,
                })),
            })
            .await
            .unwrap();
        let mut circuit = tokio::time::timeout(
            Duration::from_secs(5),
            client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
        )
        .await
        .expect("accept should return the waiting call")
        .unwrap()
        .into_inner();

        // The accept yields the circuit and who is on it.
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Established should arrive")
            .unwrap()
            .expect("Established");
        let Some(usession::from_engine::Message::Established(established)) = first.message else {
            panic!("expected Established, got {:?}", first.message);
        };
        assert_eq!(
            established.remote,
            Some(wire_address(&Address::Station(id("N7LEM")))),
            "the caller"
        );
        assert_eq!(
            established.local,
            Some(wire_address(&Address::Station(id("NJ7P")))),
            "what they called"
        );
        assert_eq!(established.port.as_deref(), Some("vhf"));
        assert_eq!(
            established.user, None,
            "an AX.25 link's remote is the operator"
        );

        // The application answers, and it reaches the wire.
        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Data(b"HELLO OM".to_vec())),
            })
            .await
            .unwrap();
        let i = wait_for(&engine.wire, |f| {
            matches!(f.control(), ControlField::I { .. })
        });
        assert_eq!(i.info().as_ref(), b"HELLO OM");

        // The caller's first text is what made the session, and is
        // read first; then the caller answers, and it reaches the
        // application.
        read_hello(&mut circuit).await;
        let reply = protocol::ax25::Frame::command_i(
            id("NJ7P"),
            id("N7LEM"),
            Seq::new(1, Modulus::Mod8).unwrap(),
            Seq::zero(Modulus::Mod8),
            Poll::NoPoll,
            Pid::NoLayer3,
            b"HI THERE",
        );
        engine.switch.route_frame(VHF, &reply.encode());

        let next = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("the data should arrive")
            .unwrap()
            .expect("data");
        assert_eq!(
            next.message,
            Some(usession::from_engine::Message::Data(b"HI THERE".to_vec()))
        );
    }

    /// A circuit accepted from N7LEM, with both of the client's ends:
    /// the `Inbound` sender it writes to and the stream it reads from.
    async fn accepted_circuit(
        engine: &Engine,
        client: &mut SessionsClient<tonic::transport::Channel>,
    ) -> (
        tokio::sync::mpsc::Sender<Inbound>,
        tonic::Streaming<usession::FromEngine>,
    ) {
        let listener = client
            .listen(ax25_listen("NJ7P"))
            .await
            .unwrap()
            .into_inner()
            .listener;
        engine.switch.route_frame(VHF, &sabm());
        wait_for(&engine.wire, |f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            )
        });
        engine
            .switch
            .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));

        let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener,
                })),
            })
            .await
            .unwrap();
        let mut circuit = tokio::time::timeout(
            Duration::from_secs(5),
            client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
        )
        .await
        .expect("accept should return the waiting call")
        .unwrap()
        .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Established should arrive")
            .unwrap()
            .expect("Established");
        assert!(
            matches!(
                first.message,
                Some(usession::from_engine::Message::Established(_))
            ),
            "expected Established, got {:?}",
            first.message
        );
        read_hello(&mut circuit).await;
        (to_engine, circuit)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_link_the_peer_starts_over_is_a_reset_on_the_circuit() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let (_to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;

        // The caller sends SABM again: the link starts over and stays
        // up, and the circuit says so.
        engine.switch.route_frame(VHF, &sabm());
        wait_for(&engine.wire, |f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            )
        });
        let reset = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("the reset should arrive")
            .unwrap()
            .expect("reset");
        assert_eq!(
            reset.message,
            Some(usession::from_engine::Message::Reset(usession::Reset {
                reason: usession::ResetReason::Remote as i32,
                detail: String::new(),
            }))
        );

        // The new link's first frame is sequence zero again, and it
        // reaches the client on the same circuit.
        engine
            .switch
            .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));
        read_hello(&mut circuit).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_outruns_the_link_is_stopped_within_the_window() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let (to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;

        // The peer never acknowledges, so nothing leaves the transmit
        // window after the first four frames.  A client that keeps
        // writing must be stopped by the stream's window, not absorbed:
        // what it gets through is the window's worth of kilobytes plus
        // what the engine holds along the way to the link.
        let chunk = vec![0x42; 1024];
        let mut accepted = 0usize;
        while let Ok(result) = tokio::time::timeout(
            Duration::from_millis(250),
            to_engine.send(Inbound {
                message: Some(usession::inbound::Message::Data(chunk.clone())),
            }),
        )
        .await
        {
            result.expect("the circuit is still open");
            accepted += 1;
            assert!(
                accepted < 256,
                "the client never stopped: {accepted} KiB went in"
            );
        }
        // How many got in before that is HTTP/2's to decide, within
        // bounds that are ours: the window's worth always gets in, and
        // no more than the window, what is on the way to the link, the
        // data frames the decoder took the window back for before the
        // messages in them were taken (16 KiB each, the largest hyper
        // accepts; under load a second is in flight), and the message
        // the encoder holds.  h2 gives the window back half at a time,
        // which is why the count moves between runs.  The window
        // itself is asserted exactly where h2 reports it, in
        // each_circuit_is_offered_a_window_of_the_engines_size.
        let window = WINDOW as usize / 1024;
        let frame = 16;
        assert!(
            (window - 1..=window + ON_THE_WAY + 2 * frame + 1).contains(&accepted),
            "the engine's window is {window} KiB and it holds {ON_THE_WAY} more toward the link, \
             but {accepted} KiB went in"
        );

        // It is backpressure, not a hang: the client writes again once
        // the peer acknowledges.  The window is given back to the
        // client half at a time, so the peer has to keep acknowledging
        // for the backlog to move.
        let peer = acknowledging_peer(&engine);
        tokio::time::timeout(
            Duration::from_secs(5),
            to_engine.send(Inbound {
                message: Some(usession::inbound::Message::Data(b"the last word".to_vec())),
            }),
        )
        .await
        .expect("the client resumed")
        .expect("the circuit is still open");

        // The peer hangs up.  That frees everything waiting on the
        // link, and the client hears that the circuit is closed.
        let disc = protocol::ax25::Frame::command_u(
            id("NJ7P"),
            id("N7LEM"),
            UnnumberedKind::Disc,
            Poll::Poll,
        );
        engine.switch.route_frame(VHF, &disc.encode());
        let closed = match tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Close should arrive")
            .unwrap()
        {
            Some(usession::FromEngine {
                message: Some(usession::from_engine::Message::Close(closed)),
            }) => closed,
            Some(other) => panic!("expected Close, got {:?}", other.message),
            None => panic!("the stream ended without Close"),
        };
        assert_eq!(closed.reason, usession::CloseReason::Normal as i32);
        peer.join().unwrap();
    }

    /// A peer that acknowledges every I-frame it hears, until the link
    /// answers its DISC.
    fn acknowledging_peer(engine: &Engine) -> std::thread::JoinHandle<()> {
        let wire = engine.wire.clone();
        let switch = engine.switch.clone();
        std::thread::spawn(move || {
            while let Ok(raw) = wire.recv_timeout(Duration::from_secs(5)) {
                let frame = protocol::ax25::Frame::parse(&raw).expect("valid AX.25");
                match frame.control() {
                    ControlField::I { ns, .. } => {
                        let rr = protocol::ax25::Frame::response_s(
                            id("NJ7P"),
                            id("N7LEM"),
                            protocol::ax25::frame::SupervisoryKind::Rr,
                            ns.next(),
                            protocol::ax25::frame::Final::NotFinal,
                        );
                        switch.route_frame(VHF, &rr.encode());
                    }
                    ControlField::U {
                        kind: UnnumberedKind::Ua,
                        ..
                    } => return,
                    _ => {}
                }
            }
            panic!("the link never answered the DISC");
        })
    }

    /// An Accept stream on the engine's connection, as h2 sees it.
    ///
    /// The response future is returned with the stream: the caller
    /// keeps it, so that h2 has no reason to give the stream up.
    async fn raw_stream(
        h2: h2::client::SendRequest<Bytes>,
        engine: &Engine,
    ) -> (
        h2::client::SendRequest<Bytes>,
        h2::client::ResponseFuture,
        h2::SendStream<Bytes>,
    ) {
        let mut h2 = h2.ready().await.unwrap();
        let request = tonic::codegen::http::Request::builder()
            .method("POST")
            .uri(format!("{}/usession.Sessions/Accept", engine.address))
            .header("content-type", "application/grpc")
            .header("te", "trailers")
            .body(())
            .unwrap();
        let (response, stream) = h2.send_request(request, false).unwrap();
        (h2, response, stream)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_circuit_is_offered_a_window_of_the_engines_size() {
        let engine = engine().await;
        let tcp = tokio::net::TcpStream::connect(engine.address.trim_start_matches("http://"))
            .await
            .unwrap();
        let (h2, connection) = h2::client::handshake(tcp).await.unwrap();
        tokio::spawn(connection);
        let mut h2 = h2.ready().await.unwrap();

        // The server's settings arrive before it answers anything, so
        // once one request has been answered they are in force.
        let ports = tonic::codegen::http::Request::builder()
            .method("POST")
            .uri(format!("{}/usession.Sessions/Ports", engine.address))
            .header("content-type", "application/grpc")
            .header("te", "trailers")
            .body(())
            .unwrap();
        let (response, mut body) = h2.send_request(ports, false).unwrap();
        body.send_data(Bytes::from_static(&[0, 0, 0, 0, 0]), true)
            .unwrap();
        let answered = tokio::time::timeout(Duration::from_secs(5), response)
            .await
            .expect("the engine should answer")
            .unwrap();
        assert_eq!(answered.status(), 200);

        // Two circuits, each with a window of its own: the window is
        // per stream, and the connection holds more than one of them.
        let (h2, _first_answer, mut first) = raw_stream(h2, &engine).await;
        let (_h2, _second_answer, mut second) = raw_stream(h2, &engine).await;
        for stream in [&mut first, &mut second] {
            stream.reserve_capacity(1 << 20);
            tokio::time::timeout(
                Duration::from_secs(5),
                std::future::poll_fn(|cx| stream.poll_capacity(cx)),
            )
            .await
            .expect("capacity should be assigned")
            .expect("the stream is open")
            .unwrap_or_else(|e| panic!("the stream is open: {e:?}"));
            assert_eq!(stream.capacity(), WINDOW as usize);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_v22_caller_is_answered_and_its_frames_reach_the_application() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let listener = client
            .listen(ax25_listen("NJ7P"))
            .await
            .unwrap()
            .into_inner()
            .listener;

        // The caller asks for v2.2, which this engine speaks.
        let sabme = protocol::ax25::Frame::command_u(
            id("NJ7P"),
            id("N7LEM"),
            UnnumberedKind::Sabme,
            Poll::Poll,
        );
        engine.switch.route_frame(VHF, &sabme.encode());
        let answer = wait_for(&engine.wire, |f| {
            matches!(f.control(), ControlField::U { .. })
        });
        assert_eq!(
            answer.control(),
            &ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: protocol::ax25::frame::PollFinal::Final(
                    protocol::ax25::frame::Final::Final
                ),
            },
            "a SABME is answered UA, not refused"
        );

        // The caller's first I-frame has a two-byte control field.  It
        // must be read as such: the link knows its modulus.  It is
        // also what makes the session, so it comes before the accept.
        let i = protocol::ax25::Frame::command_i(
            id("NJ7P"),
            id("N7LEM"),
            Seq::zero(Modulus::Mod128),
            Seq::zero(Modulus::Mod128),
            Poll::NoPoll,
            Pid::NoLayer3,
            b"HI THERE",
        );
        engine.switch.route_frame(VHF, &i.encode());

        let (to_engine, from_client) = tokio::sync::mpsc::channel(4);
        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener,
                })),
            })
            .await
            .unwrap();
        let mut circuit = tokio::time::timeout(
            Duration::from_secs(5),
            client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
        )
        .await
        .expect("accept should return the waiting call")
        .unwrap()
        .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Established should arrive")
            .unwrap()
            .expect("Established");
        assert!(
            matches!(
                first.message,
                Some(usession::from_engine::Message::Established(_))
            ),
            "expected Established, got {:?}",
            first.message
        );

        let next = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("the data should arrive")
            .unwrap()
            .expect("data");
        assert_eq!(
            next.message,
            Some(usession::from_engine::Message::Data(b"HI THERE".to_vec()))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_goes_away_takes_its_listeners_with_it() {
        let engine = engine().await;
        let mut leaving = client(&engine).await;
        let mut staying = client(&engine).await;

        leaving.listen(ax25_listen("NJ7P")).await.unwrap();
        let status = staying.status(StatusRequest {}).await.unwrap().into_inner();
        assert_eq!(
            status.listeners.len(),
            1,
            "the listener is there while its client is"
        );
        assert_eq!(engine.switch.listeners().len(), 1);

        // The connection to the client that listened is lost.  Nobody
        // is left to accept on its listener, so a caller must not be
        // answered on its behalf: the listener goes, from both tables.
        drop(leaving);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let status = staying.status(StatusRequest {}).await.unwrap().into_inner();
            if status.listeners.is_empty() && engine.switch.listeners().len() == 0 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the listener outlived its connection: {} in the engine, {} in the switch",
                status.listeners.len(),
                engine.switch.listeners().len()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_listener_is_its_own_connections_and_no_other() {
        let engine = engine().await;
        let mut owner = client(&engine).await;
        let mut other = client(&engine).await;

        let listener = owner
            .listen(ax25_listen("NJ7P"))
            .await
            .unwrap()
            .into_inner()
            .listener;

        // Another connection cannot close it or accept on it: to that
        // connection there is no such listener.
        let closed = other
            .close_listener(CloseListenerRequest { listener })
            .await
            .expect_err("another connection's listener is not ours to close");
        assert_eq!(closed.code(), tonic::Code::NotFound);

        let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener,
                })),
            })
            .await
            .unwrap();
        let mut accepted = other
            .accept(tokio_stream::wrappers::ReceiverStream::new(from_client))
            .await
            .unwrap()
            .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), accepted.message())
            .await
            .expect("another connection's listener is not ours to accept on")
            .unwrap()
            .expect("Failed");
        let Some(usession::from_engine::Message::Failed(failed)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(failed.reason, FailureReason::NoSuchListener as i32);

        // Its owner still has it.
        owner
            .close_listener(CloseListenerRequest { listener })
            .await
            .expect("the owner closes its own listener");
    }

    async fn connect_ax25(
        client: &mut SessionsClient<tonic::transport::Channel>,
        dst: &str,
        src: &str,
        port: Option<String>,
    ) -> (
        tokio::sync::mpsc::Sender<usession::Outbound>,
        tonic::Streaming<usession::FromEngine>,
    ) {
        let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
        to_engine
            .send(usession::Outbound {
                message: Some(usession::outbound::Message::Endpoint(usession::Endpoint {
                    endpoint: Some(usession::endpoint::Endpoint::Ax25(usession::Ax25Endpoint {
                        dst: Some(wire_station(&id(dst))),
                        src: Some(wire_station(&id(src))),
                        via: vec![],
                        port,
                    })),
                })),
            })
            .await
            .unwrap();
        let circuit = tokio::time::timeout(
            Duration::from_secs(5),
            client.connect(tokio_stream::wrappers::ReceiverStream::new(from_client)),
        )
        .await
        .expect("connect should answer")
        .unwrap()
        .into_inner();
        (to_engine, circuit)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_to_an_alias_is_answered_as_and_reported_under_the_alias() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let listener = client
            .listen(ax25_listen("RELAY"))
            .await
            .unwrap()
            .into_inner()
            .listener;

        // N7LEM calls RELAY, an alias of the port whose callsign is NJ7P.
        let sabm = protocol::ax25::Frame::command_u(
            id("RELAY"),
            id("N7LEM"),
            UnnumberedKind::Sabm,
            Poll::Poll,
        );
        engine.switch.route_frame(VHF, &sabm.encode());
        let ua = wait_for(&engine.wire, |f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            )
        });
        assert_eq!(ua.src_id(), &id("RELAY"), "the UA is RELAY's");
        engine
            .switch
            .route_frame(VHF, &first_text("RELAY", "N7LEM", Modulus::Mod8));

        let (_to_engine, from_client) = tokio::sync::mpsc::channel(1);
        _to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener,
                })),
            })
            .await
            .unwrap();
        let mut circuit = tokio::time::timeout(
            Duration::from_secs(5),
            client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
        )
        .await
        .expect("accept should return the waiting call")
        .unwrap()
        .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Established should arrive")
            .unwrap()
            .expect("Established");
        let Some(usession::from_engine::Message::Established(established)) = first.message else {
            panic!("expected Established, got {:?}", first.message);
        };
        assert_eq!(
            established.local,
            Some(wire_address(&Address::Station(id("RELAY"))))
        );
        assert_eq!(
            established.remote,
            Some(wire_address(&Address::Station(id("N7LEM"))))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_naming_no_port_from_an_address_no_port_answers_to_fails_at_once() {
        let engine = engine().await;
        let mut client = client(&engine).await;

        // K7ABC is nobody's address here, and no port is named, so
        // nothing says which port the call would go out on.
        let (_to_engine, mut circuit) = connect_ax25(&mut client, "W1AW", "K7ABC", None).await;
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Failed should arrive at once")
            .unwrap()
            .expect("Failed");
        let Some(usession::from_engine::Message::Failed(failed)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(failed.reason, FailureReason::NoSuchPort as i32);
        assert_eq!(failed.detail, "no port answers to K7ABC");
        assert!(
            engine.wire.try_recv().is_err(),
            "nothing goes out for a call that cannot be placed"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_on_a_port_that_is_not_there_fails_at_once() {
        let engine = engine().await;
        let mut client = client(&engine).await;

        let (_to_engine, mut circuit) =
            connect_ax25(&mut client, "W1AW", "K7ABC", Some("uhf".to_owned())).await;
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Failed should arrive at once")
            .unwrap()
            .expect("Failed");
        let Some(usession::from_engine::Message::Failed(failed)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(failed.reason, FailureReason::NoSuchPort as i32);
        assert_eq!(failed.detail, "no port named \"uhf\"");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_listen_on_a_port_this_engine_does_not_offer_is_refused() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        for (bad, message) in [
            ("", "there is no port named \"\"; the ports are vhf, LOCAL"),
            (
                "uhf",
                "there is no port named \"uhf\"; the ports are vhf, LOCAL",
            ),
        ] {
            let mut request = ax25_listen("NJ7P");
            if let Some(usession::listen_request::Listen::Ax25(ref mut ax25)) = request.listen {
                ax25.ports = vec![bad.to_owned()];
            }
            let status = client.listen(request).await.unwrap_err();
            assert_eq!(status.code(), tonic::Code::InvalidArgument);
            assert_eq!(status.message(), message);
        }
        let status = client.status(StatusRequest {}).await.unwrap().into_inner();
        assert!(status.listeners.is_empty(), "nothing was registered");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_on_a_port_this_engine_does_not_offer_is_refused() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
        to_engine
            .send(usession::Outbound {
                message: Some(usession::outbound::Message::Endpoint(usession::Endpoint {
                    endpoint: Some(usession::endpoint::Endpoint::Ax25(usession::Ax25Endpoint {
                        dst: Some(wire_station(&id("W1AW"))),
                        src: Some(wire_station(&id("NJ7P"))),
                        via: vec![],
                        port: Some(String::new()),
                    })),
                })),
            })
            .await
            .unwrap();
        let mut circuit = client
            .connect(tokio_stream::wrappers::ReceiverStream::new(from_client))
            .await
            .unwrap()
            .into_inner();
        let first = circuit.message().await.unwrap().expect("Failed");
        let Some(usession::from_engine::Message::Failed(failed)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(failed.reason, FailureReason::NoSuchPort as i32);
        assert_eq!(failed.detail, "no port named \"\"");
        assert!(engine.wire.try_recv().is_err(), "nothing goes out");
    }

    #[test]
    fn shutting_down_with_a_stalled_circuit_does_not_wait_for_the_link() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (engine, to_engine, circuit) = runtime.block_on(async {
            let engine = engine().await;
            let mut client = client(&engine).await;
            let (to_engine, circuit) = accepted_circuit(&engine, &mut client).await;
            (engine, to_engine, circuit)
        });

        // The peer never acknowledges, and the client writes until
        // the engine stops it: a pump's writer is now blocked on the
        // link's full request channel, on a blocking thread.
        runtime.block_on(async {
            let chunk = vec![0x42; 1024];
            while tokio::time::timeout(
                Duration::from_millis(250),
                to_engine.send(Inbound {
                    message: Some(usession::inbound::Message::Data(chunk.clone())),
                }),
            )
            .await
            .is_ok()
            {}
        });

        // Shutdown as main does it: the links come down first, so
        // their attachments drop and every blocked writer returns.
        // The runtime then has nothing to wait for.
        engine.switch.shutdown();
        let started = std::time::Instant::now();
        runtime.shutdown_timeout(Duration::from_secs(10));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the runtime waited {:?} on a writer the link should have released",
            started.elapsed()
        );
        drop((to_engine, circuit, engine));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_hears_that_the_engine_is_shutting_down() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let (_to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;

        engine.switch.shutdown();
        let last = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Close should arrive")
            .unwrap()
            .expect("Close, not the end of the stream");
        let Some(usession::from_engine::Message::Close(close)) = last.message else {
            panic!("expected Close, got {:?}", last.message);
        };
        assert_eq!(close.reason, usession::CloseReason::EngineShutdown as i32);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_netrom_listener_is_reported_with_its_protocol_and_no_port() {
        let engine = netrom_engine("NJ7P").await;
        let mut client = client(&engine).await;
        let listener = client
            .listen(ListenRequest {
                listen: Some(usession::listen_request::Listen::Netrom(
                    usession::NetromListen {
                        station: Some(wire_station(&id("NJ7P"))),
                        advertise: vec![],
                    },
                )),
                backlog: None,
            })
            .await
            .unwrap()
            .into_inner()
            .listener;
        let status = client.status(StatusRequest {}).await.unwrap().into_inner();
        assert_eq!(status.listeners.len(), 1);
        let l = &status.listeners[0];
        assert_eq!(l.listener, listener);
        assert_eq!(l.protocol, usession::Protocol::Netrom as i32);
        assert_eq!(l.address, Some(wire_address(&Address::Station(id("NJ7P")))));
        assert_eq!(
            l.ports,
            Vec::<String>::new(),
            "a circuit above the links has no port"
        );
    }

    #[test]
    fn serving_the_session_interface_says_the_address_it_bound() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (wire_tx, _wire) = crossbeam_channel::unbounded();
        let mut ports = Map::new();
        ports.insert(VHF, test_mac(wire_tx));
        let switch = switch::Handle::new(Arc::new(ports), id("NJ7P"), mgmt_tx);
        let mgmt = switch.clone();
        std::thread::spawn(move || switch::run_management(mgmt_rx, mgmt));
        let (_reporter, health) = tonic_health::server::health_reporter();

        let asked = crate::listen::Listen::Tcp("127.0.0.1:0".parse().unwrap());
        let bound = serve(runtime.handle(), &asked, switch, None, None, health).unwrap();

        let crate::listen::Listen::Tcp(address) = bound else {
            panic!("a TCP listen binds a TCP address, not {bound}");
        };
        assert_eq!(address.ip(), std::net::Ipv4Addr::LOCALHOST);
        assert_ne!(
            address.port(),
            0,
            "port 0 asks the kernel for one; what it gave is what a client must reach"
        );
        assert!(
            std::net::TcpStream::connect(address).is_ok(),
            "the address it reported is the one it is serving on"
        );
    }

    #[tokio::test]
    async fn a_telnet_or_ssh_listen_is_refused_as_usrvs_to_serve() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let address = || {
            Some(usession::Socket {
                address: "127.0.0.1:8010".into(),
            })
        };
        for listen in [
            usession::listen_request::Listen::Telnet(usession::TelnetListen {
                address: address(),
                tls: None,
                srp: false,
                service: "telnet".to_owned(),
            }),
            usession::listen_request::Listen::Ssh(usession::SshListen {
                address: address(),
                host_key: String::new(),
                service: "ssh".to_owned(),
            }),
        ] {
            let refused = client
                .listen(ListenRequest {
                    listen: Some(listen),
                    backlog: None,
                })
                .await
                .expect_err("ukza speaks no terminal protocol");
            assert_eq!(refused.code(), tonic::Code::Unimplemented);
            assert_eq!(
                refused.message(),
                "ukza speaks the radio protocols; telnet and SSH are usrv's to serve"
            );
        }
        let status = client.status(StatusRequest {}).await.unwrap().into_inner();
        assert!(status.listeners.is_empty());
    }

    #[tokio::test]
    async fn a_listen_for_a_protocol_the_engine_does_not_run_is_refused() {
        // A listen says what the client serves, and it is answered
        // against what this engine runs: nothing above the link layer
        // can be in service on a station ID for a protocol the node
        // does not do, so the client is told at once rather than left
        // waiting for calls that cannot arrive.
        let engine = engine().await;
        let mut client = client(&engine).await;
        let refused = client
            .listen(ListenRequest {
                listen: Some(usession::listen_request::Listen::Netrom(
                    usession::NetromListen {
                        station: Some(wire_station(&id("NJ7P"))),
                        advertise: std::vec![],
                    },
                )),
                backlog: None,
            })
            .await
            .expect_err("no router, so no NET/ROM");
        assert_eq!(refused.code(), tonic::Code::Unimplemented);
        assert!(refused.message().contains("NET/ROM"), "{refused:?}");

        let refused = client
            .listen(ListenRequest {
                listen: Some(usession::listen_request::Listen::Rose(
                    usession::RoseListen { address: None },
                )),
                backlog: None,
            })
            .await
            .expect_err("no ROSE either");
        assert_eq!(refused.code(), tonic::Code::Unimplemented);
        assert!(refused.message().contains("ROSE"), "{refused:?}");

        // And nothing was registered on the way to being refused.
        let status = client.status(StatusRequest {}).await.unwrap().into_inner();
        assert!(status.listeners.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_listen_takes_a_connection_the_backlog_had_no_room_for() {
        // A link is admitted because a text service answers the
        // address, and offered to it -- but a service whose backlog is
        // full cannot take it, and the link waits with nobody.  The
        // next listen is what says who takes it, so serving a listen
        // asks what is already connected, not only what arrives next.
        let engine = engine().await;
        let mut client = client(&engine).await;
        let _full = client
            .listen(ListenRequest {
                backlog: Some(1),
                ..ax25_listen("NJ7P")
            })
            .await
            .unwrap()
            .into_inner()
            .listener;

        // Two callers: the first fills that backlog, the second finds
        // no room and stays up unserved.
        engine.switch.route_frame(VHF, &sabm());
        wait_for(&engine.wire, |f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            ) && f.dst_id() == &id("N7LEM")
        });
        engine.switch.route_frame(
            VHF,
            &protocol::ax25::Frame::command_u(
                id("NJ7P"),
                id("VK2DOT"),
                UnnumberedKind::Sabm,
                Poll::Poll,
            )
            .encode(),
        );
        wait_for(&engine.wire, |f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            ) && f.dst_id() == &id("VK2DOT")
        });

        // A second service registers, and the link that had nobody is
        // offered to it.
        let listener = client
            .listen(ax25_listen("NJ7P"))
            .await
            .unwrap()
            .into_inner()
            .listener;
        let (to_engine, from_client) = tokio::sync::mpsc::channel(4);
        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener,
                })),
            })
            .await
            .unwrap();
        let mut circuit = tokio::time::timeout(
            Duration::from_secs(5),
            client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
        )
        .await
        .expect("the waiting link is offered to the new listener")
        .unwrap()
        .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Established should arrive")
            .unwrap()
            .expect("Established");
        let Some(usession::from_engine::Message::Established(established)) = first.message else {
            panic!("expected Established, got {:?}", first.message);
        };
        assert_eq!(
            established.remote,
            Some(wire_address(&Address::Station(id("VK2DOT")))),
            "the caller nobody had room for"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_rose_wildcard_listener_registers_and_arngll_has_no_connected_mode() {
        let engine = rose_engine("NJ7P", "2043651001", std::vec![]).await;
        let mut client = client(&engine).await;
        client
            .listen(ListenRequest {
                listen: Some(usession::listen_request::Listen::Rose(
                    usession::RoseListen { address: None },
                )),
                backlog: None,
            })
            .await
            .unwrap();
        let status = client.status(StatusRequest {}).await.unwrap().into_inner();
        assert_eq!(status.listeners.len(), 1);
        assert_eq!(
            status.listeners[0].protocol,
            usession::Protocol::Rose as i32
        );
        assert_eq!(
            status.listeners[0].address, None,
            "a wildcard names no address"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_netrom_circuit_between_two_nodes_is_learned_placed_accepted_and_spoken_on() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
        let mut a = netrom_engine("N7LEM").await;
        let mut b = netrom_engine("VK2DOT").await;
        wire_together(&mut a, &mut b);
        let mut on_a = client(&a).await;
        let mut on_b = client(&b).await;

        // A serves N7LEM over NET/ROM and advertises it as NODEA.
        let listener = on_a
            .listen(ListenRequest {
                listen: Some(usession::listen_request::Listen::Netrom(
                    usession::NetromListen {
                        station: Some(wire_station(&id("N7LEM"))),
                        advertise: vec![usession::Advertisement {
                            alias: Some(usession::Alias {
                                alias: "NODEA".into(),
                            }),
                            quality: 255,
                        }],
                    },
                )),
                backlog: None,
            })
            .await
            .unwrap()
            .into_inner()
            .listener;

        // B learns of N7LEM from A's NODES, within a few intervals.
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let learned = loop {
            let routes = on_b.routes(RoutesRequest {}).await.unwrap().into_inner();
            if let Some(d) = routes
                .destinations
                .iter()
                .find(|d| d.station == Some(wire_station(&id("N7LEM"))))
            {
                break d.clone();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "B never learned N7LEM: {routes:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        assert_eq!(learned.neighbour, Some(wire_station(&id("N7LEM"))));
        assert_eq!(learned.port, "vhf");
        assert_eq!(learned.alias.map(|a| a.alias), Some("NODEA".into()));
        // (200 * 255 + 128) / 256 = 199: A's own entry for N7LEM is
        // not in its broadcast; B's route is the neighbour's own.
        assert_eq!(learned.quality, 200);

        // B calls N7LEM over NET/ROM for VK2DOT-5.
        let (to_b, from_client) = tokio::sync::mpsc::channel(4);
        to_b.send(usession::Outbound {
            message: Some(usession::outbound::Message::Endpoint(usession::Endpoint {
                endpoint: Some(usession::endpoint::Endpoint::Netrom(
                    usession::NetromEndpoint {
                        dst: Some(wire_station(&id("N7LEM"))),
                        user: Some(wire_station(&id("VK2DOT-5"))),
                    },
                )),
            })),
        })
        .await
        .unwrap();
        let mut placed = on_b
            .connect(tokio_stream::wrappers::ReceiverStream::new(from_client))
            .await
            .unwrap()
            .into_inner();

        // A takes it.
        let (to_a, from_a_client) = tokio::sync::mpsc::channel(4);
        to_a.send(Inbound {
            message: Some(usession::inbound::Message::Take(usession::Take {
                listener,
            })),
        })
        .await
        .unwrap();
        let mut taken = on_a
            .accept(tokio_stream::wrappers::ReceiverStream::new(from_a_client))
            .await
            .unwrap()
            .into_inner();
        let established_a = tokio::time::timeout(Duration::from_secs(20), taken.message())
            .await
            .expect("the circuit should be taken")
            .unwrap()
            .expect("Established");
        let Some(usession::from_engine::Message::Established(e)) = established_a.message else {
            panic!("expected Established on A, got {:?}", established_a.message);
        };
        assert_eq!(e.protocol, usession::Protocol::Netrom as i32);
        assert_eq!(
            e.port.as_deref(),
            Some("vhf"),
            "the port the circuit's frames arrived on"
        );
        assert_eq!(
            e.remote,
            Some(wire_address(&Address::Station(id("VK2DOT"))))
        );
        assert_eq!(e.local, Some(wire_address(&Address::Station(id("N7LEM")))));
        assert_eq!(
            e.user,
            Some(wire_station(&id("VK2DOT-5"))),
            "the operator behind the circuit, from the connect request"
        );

        let established_b = tokio::time::timeout(Duration::from_secs(20), placed.message())
            .await
            .expect("the circuit should come up")
            .unwrap()
            .expect("Established");
        let Some(usession::from_engine::Message::Established(e)) = established_b.message else {
            panic!("expected Established on B, got {:?}", established_b.message);
        };
        assert_eq!(e.protocol, usession::Protocol::Netrom as i32);
        assert_eq!(
            e.port, None,
            "a circuit this node placed rides whatever link its next hop is on"
        );
        assert_eq!(e.remote, Some(wire_address(&Address::Station(id("N7LEM")))));
        assert_eq!(
            e.local,
            Some(wire_address(&Address::Station(id("VK2DOT-5"))))
        );

        // Data both ways.
        to_b.send(usession::Outbound {
            message: Some(usession::outbound::Message::Data(
                b"hello from B\r".to_vec(),
            )),
        })
        .await
        .unwrap();
        let heard = tokio::time::timeout(Duration::from_secs(20), taken.message())
            .await
            .expect("data should arrive on A")
            .unwrap()
            .expect("Data");
        assert_eq!(
            heard.message,
            Some(usession::from_engine::Message::Data(
                b"hello from B\r".to_vec()
            ))
        );
        to_a.send(Inbound {
            message: Some(usession::inbound::Message::Data(b"hi from A\r".to_vec())),
        })
        .await
        .unwrap();
        let heard = tokio::time::timeout(Duration::from_secs(20), placed.message())
            .await
            .expect("data should arrive on B")
            .unwrap()
            .expect("Data");
        assert_eq!(
            heard.message,
            Some(usession::from_engine::Message::Data(
                b"hi from A\r".to_vec()
            ))
        );

        // Both show the circuit: A took it on the port its frames
        // arrived on, B placed it and rides whatever its next hop is on.
        let status = on_a.status(StatusRequest {}).await.unwrap().into_inner();
        assert_eq!(status.circuits.len(), 1);
        assert_eq!(
            status.circuits[0].protocol,
            usession::Protocol::Netrom as i32
        );
        assert_eq!(status.circuits[0].port.as_deref(), Some("vhf"));
        assert!(status.circuits[0].inbound);

        // B hangs up; A hears the close.
        to_b.send(usession::Outbound {
            message: Some(usession::outbound::Message::Disconnect(
                usession::Disconnect {},
            )),
        })
        .await
        .unwrap();
        let last = tokio::time::timeout(Duration::from_secs(20), taken.message())
            .await
            .expect("A should hear the close")
            .unwrap()
            .expect("Close");
        let Some(usession::from_engine::Message::Close(close)) = last.message else {
            panic!("expected Close on A, got {:?}", last.message);
        };
        assert_eq!(close.reason, usession::CloseReason::Normal as i32);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn two_nodes_configured_as_each_others_inp3_neighbour_measure_their_interlink() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
        let inp3 = crate::config::Inp3Config {
            rtt_interval: Duration::from_secs(2),
            rtt_timeout: Duration::from_secs(2),
            rtt_retries: 1,
            negative_delay: Duration::from_secs(2),
            ..crate::config::Inp3Config::default()
        };
        let route = |to: &str| crate::config::StaticRoute {
            neighbor: id(to),
            port: VHF,
            quality: Quality::new(200).unwrap(),
            inp3: true,
        };
        // Both place a link to the other at once: the calls collide.
        let mut a = netrom_engine_with("N7LEM", vec![route("VK2DOT")], Some(inp3.clone())).await;
        let mut b = netrom_engine_with("VK2DOT", vec![route("N7LEM")], Some(inp3)).await;
        wire_together(&mut a, &mut b);
        let mut on_a = client(&a).await;

        // A's table gains an INP3 route to VK2DOT: one hop, reported at
        // 254 less the hop, and the NET/ROM one of the configured route.
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let routes = on_a.routes(RoutesRequest {}).await.unwrap().into_inner();
            let to_b: Vec<u32> = routes
                .destinations
                .iter()
                .filter(|d| d.station == Some(wire_station(&id("VK2DOT"))))
                .map(|d| d.quality)
                .collect();
            if to_b.contains(&253) {
                assert!(to_b.contains(&200), "the configured NET/ROM route stands");
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "A never measured its interlink to B: {routes:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// A's first SABME goes on air before B is listening: B's own
    /// SABME is answered, A retries into B's connected link, and the
    /// reset must still bring both up, as on the ether at start.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_inp3_neighbours_come_up_when_the_first_sabme_is_lost() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
        let inp3 = crate::config::Inp3Config {
            rtt_interval: Duration::from_secs(2),
            rtt_timeout: Duration::from_secs(2),
            rtt_retries: 1,
            negative_delay: Duration::from_secs(2),
            ..crate::config::Inp3Config::default()
        };
        let route = |to: &str| crate::config::StaticRoute {
            neighbor: id(to),
            port: VHF,
            quality: Quality::new(200).unwrap(),
            inp3: true,
        };
        let mut a = netrom_engine_with("N7LEM", vec![route("VK2DOT")], Some(inp3.clone())).await;
        let mut b = netrom_engine_with("VK2DOT", vec![route("N7LEM")], Some(inp3)).await;
        wire_together_losing(&mut a, &mut b, |nth, _| nth == 0);
        let mut on_a = client(&a).await;
        let mut on_b = client(&b).await;

        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let a_sees = on_a.routes(RoutesRequest {}).await.unwrap().into_inner();
            let b_sees = on_b.routes(RoutesRequest {}).await.unwrap().into_inner();
            let measured = |routes: &RoutesReply, who: &str| {
                routes
                    .destinations
                    .iter()
                    .any(|d| d.station == Some(wire_station(&id(who))) && d.quality == 253)
            };
            if measured(&a_sees, "VK2DOT") && measured(&b_sees, "N7LEM") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the interlink never came up both ways: A {a_sees:?}\nB {b_sees:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_netrom_call_to_an_alias_reaches_the_application_advertised_under_it() {
        let mut a = netrom_engine("N7LEM").await;
        let mut b = netrom_engine("VK2DOT").await;
        wire_together(&mut a, &mut b);
        let mut on_a = client(&a).await;
        let mut on_b = client(&b).await;

        // A's chat answers on N7LEM-2, advertised as LEMCHT.
        let listener = on_a
            .listen(ListenRequest {
                listen: Some(usession::listen_request::Listen::Netrom(
                    usession::NetromListen {
                        station: Some(wire_station(&id("N7LEM-2"))),
                        advertise: vec![usession::Advertisement {
                            alias: Some(usession::Alias {
                                alias: "LEMCHT".into(),
                            }),
                            quality: 255,
                        }],
                    },
                )),
                backlog: None,
            })
            .await
            .unwrap()
            .into_inner()
            .listener;
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let routes = on_b.routes(RoutesRequest {}).await.unwrap().into_inner();
            if routes.destinations.iter().any(|d| {
                d.station == Some(wire_station(&id("N7LEM-2")))
                    && d.alias.as_ref().map(|a| a.alias.as_str()) == Some("LEMCHT")
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "B never learned LEMCHT: {routes:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        // B calls the alias; the circuit reaches N7LEM-2.
        let (to_b, from_client) = tokio::sync::mpsc::channel(4);
        to_b.send(usession::Outbound {
            message: Some(usession::outbound::Message::Endpoint(usession::Endpoint {
                endpoint: Some(usession::endpoint::Endpoint::Netrom(
                    usession::NetromEndpoint {
                        dst: Some(wire_station(&id("LEMCHT"))),
                        user: Some(wire_station(&id("VK2DOT-5"))),
                    },
                )),
            })),
        })
        .await
        .unwrap();
        let mut placed = on_b
            .connect(tokio_stream::wrappers::ReceiverStream::new(from_client))
            .await
            .unwrap()
            .into_inner();
        let (to_a, from_a_client) = tokio::sync::mpsc::channel(4);
        to_a.send(Inbound {
            message: Some(usession::inbound::Message::Take(usession::Take {
                listener,
            })),
        })
        .await
        .unwrap();
        let mut taken = on_a
            .accept(tokio_stream::wrappers::ReceiverStream::new(from_a_client))
            .await
            .unwrap()
            .into_inner();
        let established_a = tokio::time::timeout(Duration::from_secs(20), taken.message())
            .await
            .expect("the circuit should be taken")
            .unwrap()
            .expect("Established");
        let Some(usession::from_engine::Message::Established(e)) = established_a.message else {
            panic!("expected Established on A, got {:?}", established_a.message);
        };
        assert_eq!(
            e.local,
            Some(wire_address(&Address::Station(id("N7LEM-2"))))
        );
        assert_eq!(
            e.remote,
            Some(wire_address(&Address::Station(id("VK2DOT"))))
        );
        let established_b = tokio::time::timeout(Duration::from_secs(20), placed.message())
            .await
            .expect("the circuit should come up")
            .unwrap()
            .expect("Established");
        let Some(usession::from_engine::Message::Established(e)) = established_b.message else {
            panic!("expected Established on B, got {:?}", established_b.message);
        };
        assert_eq!(
            e.remote,
            Some(wire_address(&Address::Station(id("LEMCHT"))))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_rose_call_between_two_nodes_is_restarted_placed_taken_and_spoken_on() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
        let mut a = rose_engine("N7LEM", "2080000001", vec![("2080000002", "VK2DOT")]).await;
        let mut b = rose_engine("VK2DOT", "2080000002", vec![("2080000001", "N7LEM")]).await;
        // The parties B's CALL REQUEST names, as it goes by on the wire.
        let parties: Arc<std::sync::Mutex<Option<(station::Id, station::Id)>>> = Arc::default();
        wire_together_losing(&mut b, &mut a, {
            let parties = parties.clone();
            move |_, frame| {
                if frame.pid() == Some(protocol::ax25::Pid::X25Plp)
                    && let Ok(packet) = protocol::rose::packet::Packet::parse(frame.info())
                    && let protocol::rose::packet::PacketBody::CallRequest { facilities, .. } =
                        packet.body
                    && let Ok((facilities, _)) =
                        protocol::rose::facility::Facilities::parse(&facilities)
                {
                    *parties.lock().unwrap() =
                        Some((facilities.called.call, facilities.calling.call));
                }
                false
            }
        });
        let mut on_a = client(&a).await;
        let mut on_b = client(&b).await;

        // A serves its address over ROSE.
        let listener = on_a
            .listen(ListenRequest {
                listen: Some(usession::listen_request::Listen::Rose(
                    usession::RoseListen { address: None },
                )),
                backlog: None,
            })
            .await
            .unwrap()
            .into_inner()
            .listener;

        // B calls N7LEM-9 at A's address for VK2DOT-5.
        let (to_b, from_client) = tokio::sync::mpsc::channel(4);
        to_b.send(usession::Outbound {
            message: Some(usession::outbound::Message::Endpoint(usession::Endpoint {
                endpoint: Some(usession::endpoint::Endpoint::Rose(usession::RoseEndpoint {
                    dst: Some(usession::X121 {
                        address: "2080000001".into(),
                    }),
                    user: Some(wire_station(&id("VK2DOT-5"))),
                    called: Some(wire_station(&id("N7LEM-9"))),
                })),
            })),
        })
        .await
        .unwrap();
        let mut placed = on_b
            .connect(tokio_stream::wrappers::ReceiverStream::new(from_client))
            .await
            .unwrap()
            .into_inner();

        // A takes it.
        let (to_a, from_a_client) = tokio::sync::mpsc::channel(4);
        to_a.send(Inbound {
            message: Some(usession::inbound::Message::Take(usession::Take {
                listener,
            })),
        })
        .await
        .unwrap();
        let mut taken = on_a
            .accept(tokio_stream::wrappers::ReceiverStream::new(from_a_client))
            .await
            .unwrap()
            .into_inner();
        let established_a = tokio::time::timeout(Duration::from_secs(20), taken.message())
            .await
            .expect("the call should be taken")
            .unwrap()
            .expect("Established");
        let Some(usession::from_engine::Message::Established(e)) = established_a.message else {
            panic!("expected Established on A, got {:?}", established_a.message);
        };
        assert_eq!(e.protocol, usession::Protocol::Rose as i32);
        assert_eq!(
            e.port.as_deref(),
            Some("vhf"),
            "a ROSE call came over a link on a port, like any other"
        );
        let x121 = |digits: &str| {
            Some(usession::Address {
                address: Some(usession::address::Address::X121(usession::X121 {
                    address: digits.into(),
                })),
            })
        };
        assert_eq!(e.remote, x121("2080000002"));
        assert_eq!(e.local, x121("2080000001"));
        assert_eq!(
            e.user,
            Some(wire_station(&id("VK2DOT-5"))),
            "the calling operator, from the facilities"
        );
        assert_eq!(
            *parties.lock().unwrap(),
            Some((id("N7LEM-9"), id("VK2DOT-5"))),
            "the CALL REQUEST named the called callsign and the operator"
        );

        let established_b = tokio::time::timeout(Duration::from_secs(20), placed.message())
            .await
            .expect("the call should come up")
            .unwrap()
            .expect("Established");
        let Some(usession::from_engine::Message::Established(e)) = established_b.message else {
            panic!("expected Established on B, got {:?}", established_b.message);
        };
        assert_eq!(e.protocol, usession::Protocol::Rose as i32);
        assert_eq!(e.remote, x121("2080000001"));
        assert_eq!(
            e.local,
            Some(wire_address(&Address::Station(id("VK2DOT-5"))))
        );

        // Data both ways.
        to_b.send(usession::Outbound {
            message: Some(usession::outbound::Message::Data(
                b"hello from B\r".to_vec(),
            )),
        })
        .await
        .unwrap();
        let heard = tokio::time::timeout(Duration::from_secs(20), taken.message())
            .await
            .expect("data should arrive on A")
            .unwrap()
            .expect("Data");
        assert_eq!(
            heard.message,
            Some(usession::from_engine::Message::Data(
                b"hello from B\r".to_vec()
            ))
        );
        to_a.send(Inbound {
            message: Some(usession::inbound::Message::Data(b"hi from A\r".to_vec())),
        })
        .await
        .unwrap();
        let heard = tokio::time::timeout(Duration::from_secs(20), placed.message())
            .await
            .expect("data should arrive on B")
            .unwrap()
            .expect("Data");
        assert_eq!(
            heard.message,
            Some(usession::from_engine::Message::Data(
                b"hi from A\r".to_vec()
            ))
        );

        // B hangs up: A's call ends.
        drop(to_b);
        let closed = tokio::time::timeout(Duration::from_secs(20), taken.message())
            .await
            .expect("A should hear the close")
            .unwrap()
            .expect("Close");
        assert!(
            matches!(
                closed.message,
                Some(usession::from_engine::Message::Close(_))
            ),
            "expected Close on A, got {:?}",
            closed.message
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_rose_call_to_an_address_nobody_routes_fails_as_no_route() {
        let a = rose_engine("N7LEM", "2080000001", vec![]).await;
        let mut on_a = client(&a).await;
        let (to_a, from_client) = tokio::sync::mpsc::channel(4);
        to_a.send(usession::Outbound {
            message: Some(usession::outbound::Message::Endpoint(usession::Endpoint {
                endpoint: Some(usession::endpoint::Endpoint::Rose(usession::RoseEndpoint {
                    dst: Some(usession::X121 {
                        address: "3020000001".into(),
                    }),
                    user: Some(wire_station(&id("N7LEM-5"))),
                    called: None,
                })),
            })),
        })
        .await
        .unwrap();
        let mut placed = on_a
            .connect(tokio_stream::wrappers::ReceiverStream::new(from_client))
            .await
            .unwrap()
            .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), placed.message())
            .await
            .expect("an answer")
            .unwrap()
            .expect("Failed");
        let Some(usession::from_engine::Message::Failed(f)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(f.reason, FailureReason::NoRoute as i32);
        assert_eq!(f.detail, "");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_netrom_call_to_a_node_nobody_has_heard_of_fails_as_no_route() {
        let a = netrom_engine("N7LEM").await;
        let mut on_a = client(&a).await;
        let (to_a, from_client) = tokio::sync::mpsc::channel(1);
        to_a.send(usession::Outbound {
            message: Some(usession::outbound::Message::Endpoint(usession::Endpoint {
                endpoint: Some(usession::endpoint::Endpoint::Netrom(
                    usession::NetromEndpoint {
                        dst: Some(wire_station(&id("NOBODY"))),
                        user: Some(wire_station(&id("N7LEM-1"))),
                    },
                )),
            })),
        })
        .await
        .unwrap();
        let mut circuit = on_a
            .connect(tokio_stream::wrappers::ReceiverStream::new(from_client))
            .await
            .unwrap()
            .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Failed should arrive at once")
            .unwrap()
            .expect("Failed");
        let Some(usession::from_engine::Message::Failed(failed)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(failed.reason, FailureReason::NoRoute as i32);
        assert_eq!(failed.detail, "");
        // And the table says so too.
        let routes = on_a.routes(RoutesRequest {}).await.unwrap().into_inner();
        assert!(routes.destinations.is_empty());
    }

    async fn hearing(
        client: &mut SessionsClient<tonic::transport::Channel>,
        protocols: Vec<i32>,
    ) -> tonic::Streaming<Message> {
        client
            .recv_msg(RecvMsgRequest {
                protocols,
                ports: vec![],
            })
            .await
            .unwrap()
            .into_inner()
    }

    async fn next_message(heard: &mut tonic::Streaming<Message>) -> Message {
        tokio::time::timeout(Duration::from_secs(5), heard.message())
            .await
            .expect("a datagram should arrive")
            .unwrap()
            .expect("a datagram")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_ui_frame_heard_reaches_a_subscriber_whoever_it_is_for() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let mut heard = hearing(&mut client, vec![]).await;
        // A subscription takes effect when the server has it; a frame
        // routed before then is missed, as one on the air would be.
        tokio::time::sleep(Duration::from_millis(50)).await;

        // APRS: a UI frame for nobody here, by way of a digipeater.
        let ui = protocol::ax25::Frame::ui(
            id("APRS"),
            id("N7LEM"),
            &[id("WIDE1-1")],
            Pid::NoLayer3,
            b"!4710.00N/12200.00W-",
        );
        engine.switch.route_frame(VHF, &ui.encode());
        let message = next_message(&mut heard).await;
        assert_eq!(message.port, "vhf");
        assert_eq!(
            message.addressing,
            Some(usession::message::Addressing::Ax25(
                usession::Ax25Datagram {
                    src: Some(wire_station(&id("N7LEM"))),
                    dst: Some(wire_station(&id("APRS"))),
                    via: vec![wire_station(&id("WIDE1-1"))],
                    pid: Some(0xF0),
                }
            ))
        );
        assert_eq!(message.payload, b"!4710.00N/12200.00W-".to_vec());
        assert!(message.at_unix_ms > 0);

        // A NODES broadcast is a UI frame too, told apart by its PID.
        let nodes =
            protocol::ax25::Frame::ui(id("NODES"), id("N7LEM"), &[], Pid::NetRom, b"\xffMYNODE");
        engine.switch.route_frame(VHF, &nodes.encode());
        let message = next_message(&mut heard).await;
        assert_eq!(
            message.addressing,
            Some(usession::message::Addressing::Ax25(
                usession::Ax25Datagram {
                    src: Some(wire_station(&id("N7LEM"))),
                    dst: Some(wire_station(&id("NODES"))),
                    via: vec![],
                    pid: Some(0xCF),
                }
            ))
        );
        assert_eq!(message.payload, b"\xffMYNODE".to_vec());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn send_msg_transmits_a_ui_frame_from_an_address_the_port_answers_to() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        client
            .send_msg(SendMsgRequest {
                port: "vhf".to_owned(),
                addressing: Some(usession::send_msg_request::Addressing::Ax25(
                    usession::Ax25Datagram {
                        src: Some(wire_station(&id("NJ7P"))),
                        dst: Some(wire_station(&id("CQ"))),
                        via: vec![wire_station(&id("WIDE1-1"))],
                        pid: None,
                    },
                )),
                payload: b"hello".to_vec(),
                ack: None,
            })
            .await
            .unwrap();
        let raw = engine
            .wire
            .recv_timeout(Duration::from_secs(5))
            .expect("a UI frame on the wire");
        assert_eq!(
            protocol::ax25::Frame::parse(&raw).unwrap(),
            protocol::ax25::Frame::ui(
                id("CQ"),
                id("NJ7P"),
                &[id("WIDE1-1")],
                Pid::NoLayer3,
                b"hello"
            ),
            "unset is no layer 3"
        );

        // The PID given goes on the frame.
        client
            .send_msg(SendMsgRequest {
                port: "vhf".to_owned(),
                addressing: Some(usession::send_msg_request::Addressing::Ax25(
                    usession::Ax25Datagram {
                        src: Some(wire_station(&id("NJ7P"))),
                        dst: Some(wire_station(&id("NODES"))),
                        via: vec![],
                        pid: Some(0xCF),
                    },
                )),
                payload: b"\xffMYNODE".to_vec(),
                ack: None,
            })
            .await
            .unwrap();
        let raw = engine
            .wire
            .recv_timeout(Duration::from_secs(5))
            .expect("a NODES frame on the wire");
        assert_eq!(
            protocol::ax25::Frame::parse(&raw).unwrap(),
            protocol::ax25::Frame::ui(id("NODES"), id("NJ7P"), &[], Pid::NetRom, b"\xffMYNODE")
        );
        let not_a_byte = client
            .send_msg(SendMsgRequest {
                port: "vhf".to_owned(),
                addressing: Some(usession::send_msg_request::Addressing::Ax25(
                    usession::Ax25Datagram {
                        src: Some(wire_station(&id("NJ7P"))),
                        dst: Some(wire_station(&id("CQ"))),
                        via: vec![],
                        pid: Some(0x100),
                    },
                )),
                payload: b"hello".to_vec(),
                ack: None,
            })
            .await
            .unwrap_err();
        assert_eq!(not_a_byte.code(), tonic::Code::InvalidArgument);
        assert_eq!(not_a_byte.message(), "PID 256 is not a byte");

        let refused = client
            .send_msg(SendMsgRequest {
                port: "vhf".to_owned(),
                addressing: Some(usession::send_msg_request::Addressing::Ax25(
                    usession::Ax25Datagram {
                        src: Some(wire_station(&id("K7ABC"))),
                        dst: Some(wire_station(&id("CQ"))),
                        via: vec![],
                        pid: None,
                    },
                )),
                payload: b"hello".to_vec(),
                ack: None,
            })
            .await
            .unwrap_err();
        assert_eq!(refused.code(), tonic::Code::InvalidArgument);
        assert_eq!(refused.message(), "K7ABC is not an address of port vhf");
        assert!(
            engine.wire.try_recv().is_err(),
            "nothing goes out as somebody else"
        );

        let no_port = client
            .send_msg(SendMsgRequest {
                port: "uhf".to_owned(),
                addressing: Some(usession::send_msg_request::Addressing::Ax25(
                    usession::Ax25Datagram {
                        src: Some(wire_station(&id("NJ7P"))),
                        dst: Some(wire_station(&id("CQ"))),
                        via: vec![],
                        pid: None,
                    },
                )),
                payload: vec![],
                ack: None,
            })
            .await
            .unwrap_err();
        assert_eq!(no_port.code(), tonic::Code::InvalidArgument);
        assert_eq!(
            no_port.message(),
            "there is no port named \"uhf\"; the ports are vhf, LOCAL"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_arngll_message_for_this_station_reaches_a_subscriber_and_one_is_sent() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let mut heard = hearing(&mut client, vec![usession::Datagram::Arngll as i32]).await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        // A UI frame is not what this subscriber asked for.
        let ui = protocol::ax25::Frame::ui(id("APRS"), id("N7LEM"), &[], Pid::NoLayer3, b"x");
        engine.switch.route_frame(VHF, &ui.encode());

        let us = HamAddr::try_from_callsign("NJ7P").unwrap();
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let data = protocol::arngll::FrameInfo::data(us, them, None).to_vec(b"ham data");
        engine.switch.route_frame(VHF, &data);
        let message = next_message(&mut heard).await;
        assert_eq!(
            message.addressing,
            Some(usession::message::Addressing::Arngll(
                usession::ArngllDatagram {
                    src: Some(usession::HamAddress {
                        address: "N7LEM".into()
                    }),
                    dst: Some(usession::HamAddress {
                        address: "NJ7P".into()
                    }),
                    relay: None,
                    direction: usession::Direction::Unspecified as i32,
                }
            ))
        );
        assert_eq!(message.payload, b"ham data".to_vec());

        // The reply asks for an acknowledgment, and is sent once the
        // far end gives one.
        let sending = tokio::spawn({
            let mut client = client.clone();
            async move { client.send_msg(arngll_send("N7LEM", b"reply")).await }
        });
        let (sent, _, raw) = arngll_on_wire(&engine.wire);
        let ack = protocol::arngll::relay::generate_ack(&sent, &raw).unwrap();
        engine.switch.route_frame(VHF, &ack.to_vec(&[]));
        let reply = sending.await.unwrap().expect("acknowledged").into_inner();
        assert_eq!(
            reply,
            SendMsgReply {
                acknowledged: true,
                tries: 1
            }
        );
        assert_eq!(
            raw.as_ref(),
            &protocol::arngll::FrameInfo::data(them, us, None)
                .with_ack_requested(true)
                .to_vec(b"reply")[..]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_arngll_message_names_its_relay_and_a_send_may_ask_for_no_acknowledgment() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let mut heard = hearing(&mut client, vec![usession::Datagram::Arngll as i32]).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let us = HamAddr::try_from_callsign("NJ7P").unwrap();
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let relay = HamAddr::try_from_callsign("W1AW").unwrap();

        // Heard once the relay has sent it on: the message says so.
        let data = protocol::arngll::FrameInfo::data(
            us,
            them,
            Some((relay, protocol::arngll::Direction::Outbound)),
        )
        .to_vec(b"relayed");
        engine.switch.route_frame(VHF, &data);
        let message = next_message(&mut heard).await;
        assert_eq!(
            message.addressing,
            Some(usession::message::Addressing::Arngll(
                usession::ArngllDatagram {
                    src: Some(usession::HamAddress {
                        address: "N7LEM".into()
                    }),
                    dst: Some(usession::HamAddress {
                        address: "NJ7P".into()
                    }),
                    relay: Some(usession::HamAddress {
                        address: "W1AW".into()
                    }),
                    direction: usession::Direction::Outbound as i32,
                }
            ))
        );

        // Sent through the relay asking for no acknowledgment: once,
        // toward the relay, and the reply says nobody answered.
        let mut request = arngll_send("N7LEM", b"through");
        if let Some(usession::send_msg_request::Addressing::Arngll(arngll)) =
            &mut request.addressing
        {
            arngll.relay = Some(usession::HamAddress {
                address: "W1AW".into(),
            });
        }
        request.ack = Some(false);
        let reply = client.send_msg(request).await.unwrap().into_inner();
        assert_eq!(
            reply,
            SendMsgReply {
                acknowledged: false,
                tries: 1
            }
        );
        let (sent, payload, _) = arngll_on_wire(&engine.wire);
        assert_eq!(
            sent.relay(),
            Some((relay, protocol::arngll::Direction::Inbound))
        );
        assert!(!sent.ack_requested());
        assert_eq!(payload, b"through");
        assert!(engine.wire.try_recv().is_err(), "sent once");
    }

    /// The next ARNGLL frame on the wire, parsed, with its bytes.
    fn arngll_on_wire(
        wire: &crossbeam_channel::Receiver<Bytes>,
    ) -> (protocol::arngll::FrameInfo, Vec<u8>, Bytes) {
        let raw = wire
            .recv_timeout(Duration::from_secs(5))
            .expect("an ARNGLL frame on the wire");
        let (info, payload) = protocol::arngll::FrameInfo::parse(&raw).expect("ARNGLL");
        (info, payload.to_vec(), raw)
    }

    fn arngll_send(dst: &str, payload: &[u8]) -> SendMsgRequest {
        SendMsgRequest {
            port: "vhf".to_owned(),
            addressing: Some(usession::send_msg_request::Addressing::Arngll(
                usession::ArngllDatagram {
                    src: Some(usession::HamAddress {
                        address: "NJ7P".into(),
                    }),
                    dst: Some(usession::HamAddress {
                        address: dst.into(),
                    }),
                    relay: None,
                    direction: usession::Direction::Unspecified as i32,
                },
            )),
            payload: payload.to_vec(),
            ack: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_arngll_message_to_a_station_is_sent_again_until_acknowledged() {
        let engine = arngll_engine(crate::config::PortArngll {
            ack_timeout: Duration::from_millis(300),
            retries: 1,
            ..crate::config::PortArngll::default()
        })
        .await;
        let mut client = client(&engine).await;
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();

        // Unanswered once, answered on the second try: sent, and
        // both frames on the wire asked for the acknowledgment.
        let sending = tokio::spawn({
            let mut client = client.clone();
            async move { client.send_msg(arngll_send("N7LEM", b"hello")).await }
        });
        let (first, payload, raw) = arngll_on_wire(&engine.wire);
        assert!(first.ack_requested());
        assert_eq!(first.dst(), them);
        assert_eq!(payload, b"hello");
        let (again, _, raw_again) = arngll_on_wire(&engine.wire);
        assert_eq!(raw_again, raw, "the same frame goes again");
        let ack = protocol::arngll::relay::generate_ack(&again, &raw).unwrap();
        engine.switch.route_frame(VHF, &ack.to_vec(&[]));
        let reply = sending.await.unwrap().expect("acknowledged").into_inner();
        assert_eq!(
            reply,
            SendMsgReply {
                acknowledged: true,
                tries: 2
            }
        );
        assert!(
            engine.wire.try_recv().is_err(),
            "nothing more after the ack"
        );

        // Never answered: two tries, then the send fails as unavailable.
        let failed = client
            .send_msg(arngll_send("N7LEM", b"anyone?"))
            .await
            .unwrap_err();
        assert_eq!(failed.code(), tonic::Code::Unavailable);
        assert_eq!(
            failed.message(),
            "no acknowledgment from N7LEM after 2 tries"
        );
        let (_, _, one) = arngll_on_wire(&engine.wire);
        let (_, _, two) = arngll_on_wire(&engine.wire);
        assert_eq!(one, two);
        assert!(engine.wire.try_recv().is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_secured_port_hears_and_acknowledges_what_opens_once_and_nothing_unsecured() {
        let dir = tempfile::tempdir().unwrap();
        let key = protocol::arngll::security::Key::new(*b"n7lem-nj7p key!!");
        let engine = secured_engine(
            crate::config::ArngllSecurity::keyless(dir.path().join("nj7p"))
                .sharing("N7LEM", key.clone()),
            crate::config::PortArngll::default(),
        )
        .await;
        let n7lem = crate::security::Port::start(
            crate::config::ArngllSecurity::keyless(dir.path().join("n7lem")).sharing("NJ7P", key),
        )
        .unwrap();
        let mut client = client(&engine).await;
        let mut heard = hearing(&mut client, vec![usession::Datagram::Arngll as i32]).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let us = HamAddr::try_from_callsign("NJ7P").unwrap();
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let to_us = protocol::arngll::FrameInfo::data(us, them, None).with_ack_requested(true);

        let first = n7lem.seal(&to_us, b"first").unwrap();
        engine.switch.route_frame(VHF, &first);
        assert_eq!(next_message(&mut heard).await.payload, b"first".to_vec());
        let (ack, _, _) = arngll_on_wire(&engine.wire);
        assert_eq!(
            (ack.frame_type(), ack.ack_crc()),
            (
                protocol::arngll::FrameType::Ack,
                protocol::arngll::relay::acknowledgment(&first)
            )
        );

        // The same again, one unsecured, and one altered: none is heard
        // or acknowledged.
        engine.switch.route_frame(VHF, &first);
        engine.switch.route_frame(VHF, &to_us.to_vec(b"plain"));
        let mut altered = n7lem.seal(&to_us, b"altered").unwrap();
        let at = altered.len() - 1;
        altered[at] ^= 0x01;
        engine.switch.route_frame(VHF, &altered);

        // The replay asks N7LEM for a beacon, so that a station whose
        // counter went back is found again.  The unsecured and altered
        // frames say nothing, and N7LEM is asked once, not once a frame.
        let (asking, asked, _) = arngll_on_wire(&engine.wire);
        assert_eq!(asking.frame_type(), protocol::arngll::FrameType::MacCommand);
        assert!(matches!(
            protocol::arngll::beacon::MacCommand::parse(&asked),
            Ok(protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: Some(_) })
        ));

        let last = n7lem.seal(&to_us, b"last").unwrap();
        engine.switch.route_frame(VHF, &last);
        assert_eq!(next_message(&mut heard).await.payload, b"last".to_vec());
        let (ack, _, _) = arngll_on_wire(&engine.wire);
        assert_eq!(
            ack.ack_crc(),
            protocol::arngll::relay::acknowledgment(&last)
        );
        assert!(engine.wire.try_recv().is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_secured_port_seals_each_try_anew_and_sends_nothing_it_has_no_key_for() {
        let dir = tempfile::tempdir().unwrap();
        let key = protocol::arngll::security::Key::new(*b"n7lem-nj7p key!!");
        let engine = secured_engine(
            crate::config::ArngllSecurity::keyless(dir.path().join("nj7p"))
                .sharing("N7LEM", key.clone()),
            crate::config::PortArngll {
                ack_timeout: Duration::from_millis(300),
                retries: 1,
                ..crate::config::PortArngll::default()
            },
        )
        .await;
        let n7lem = crate::security::Port::start(
            crate::config::ArngllSecurity::keyless(dir.path().join("n7lem")).sharing("NJ7P", key),
        )
        .unwrap();
        let mut client = client(&engine).await;

        let sending = tokio::spawn({
            let mut client = client.clone();
            async move { client.send_msg(arngll_send("N7LEM", b"hello")).await }
        });
        let (first, first_payload, first_raw) = arngll_on_wire(&engine.wire);
        let (again, again_payload, again_raw) = arngll_on_wire(&engine.wire);
        let sealed =
            |info: &protocol::arngll::FrameInfo| info.security().map(|s| (s.key(), s.counter()));
        assert_eq!(
            (sealed(&first), sealed(&again)),
            (
                Some((protocol::arngll::KeyId::Pair, 0)),
                Some((protocol::arngll::KeyId::Pair, 1))
            )
        );
        assert_eq!(
            n7lem.hear(&first, &first_payload, &first_raw),
            Ok(std::borrow::Cow::Borrowed(&b"hello"[..]))
        );
        assert_eq!(
            n7lem.hear(&again, &again_payload, &again_raw),
            Ok(std::borrow::Cow::Borrowed(&b"hello"[..]))
        );
        let ack = protocol::arngll::relay::generate_ack(&again, &again_raw).unwrap();
        engine.switch.route_frame(VHF, &ack.to_vec(&[]));
        let reply = sending.await.unwrap().expect("acknowledged").into_inner();
        assert_eq!(
            reply,
            SendMsgReply {
                acknowledged: true,
                tries: 2
            }
        );
        assert!(engine.wire.try_recv().is_err());

        let refused = client
            .send_msg(arngll_send("W1AW", b"hello"))
            .await
            .unwrap_err();
        assert_eq!(refused.code(), tonic::Code::FailedPrecondition);
        assert_eq!(
            refused.message(),
            "no key is shared with W1AW, and none is named to send with"
        );
        assert!(engine.wire.try_recv().is_err(), "nothing sent");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_secured_frame_through_this_port_is_opened_and_sealed_again_for_the_next_station() {
        let dir = tempfile::tempdir().unwrap();
        let first_hop = protocol::arngll::security::Key::new(*b"n7lem-nj7p key!!");
        let second_hop = protocol::arngll::security::Key::new(*b"nj7p-w1aw key!!!");
        let engine = secured_engine(
            crate::config::ArngllSecurity::keyless(dir.path().join("nj7p"))
                .sharing("N7LEM", first_hop.clone())
                .sharing("W1AW", second_hop.clone()),
            crate::config::PortArngll::default(),
        )
        .await;
        let n7lem = crate::security::Port::start(
            crate::config::ArngllSecurity::keyless(dir.path().join("n7lem"))
                .sharing("NJ7P", first_hop),
        )
        .unwrap();
        let w1aw = crate::security::Port::start(
            crate::config::ArngllSecurity::keyless(dir.path().join("w1aw"))
                .sharing("NJ7P", second_hop),
        )
        .unwrap();
        let us = HamAddr::try_from_callsign("NJ7P").unwrap();
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let far = HamAddr::try_from_callsign("W1AW").unwrap();

        let through = n7lem
            .seal(
                &protocol::arngll::FrameInfo::data(
                    far,
                    them,
                    Some((us, protocol::arngll::Direction::Inbound)),
                ),
                b"through",
            )
            .unwrap();
        engine.switch.route_frame(VHF, &through);
        let (onward, payload, raw) = arngll_on_wire(&engine.wire);
        assert_eq!(
            (
                onward.relay(),
                onward.security().map(|s| (s.key(), s.counter()))
            ),
            (
                Some((us, protocol::arngll::Direction::Outbound)),
                Some((protocol::arngll::KeyId::Pair, 0))
            )
        );
        assert_eq!(
            w1aw.hear(&onward, &payload, &raw),
            Ok(std::borrow::Cow::Borrowed(&b"through"[..]))
        );
        assert!(
            engine.wire.try_recv().is_err(),
            "no acknowledgment was asked for"
        );
    }

    /// An engine whose one port, NJ7P, is a DAMA slave.
    async fn dama_engine() -> Engine {
        engine_with_mac(|tx| Arc::new(bare_mac_of("NJ7P", tx).with_dama_slave())).await
    }

    /// A master's SABM to us, which is a poll.
    fn master_sabm(from: &str) -> Vec<u8> {
        protocol::ax25::Frame::command_u(id("NJ7P"), id(from), UnnumberedKind::Sabm, Poll::Poll)
            .as_dama_master()
            .encode()
    }

    /// A master's poll: an RR command with P set, acknowledging `nr`.
    fn master_poll(from: &str, nr: u8) -> Vec<u8> {
        protocol::ax25::Frame::command_s(
            id("NJ7P"),
            id(from),
            SupervisoryKind::Rr,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Poll::Poll,
        )
        .as_dama_master()
        .encode()
    }

    /// A master's I-frame, which asks for nothing: the turn is not
    /// given until it polls.
    fn master_data(from: &str, ns: u8, text: &[u8]) -> Vec<u8> {
        protocol::ax25::Frame::command_i(
            id("NJ7P"),
            id(from),
            Seq::new(ns, Modulus::Mod8).unwrap(),
            Seq::new(0, Modulus::Mod8).unwrap(),
            Poll::NoPoll,
            Pid::NoLayer3,
            &Bytes::copy_from_slice(text),
        )
        .as_dama_master()
        .encode()
    }

    /// The next frame on the wire, read under mod 8.
    #[allow(clippy::items_after_test_module)]
    fn on_wire(wire: &crossbeam_channel::Receiver<Bytes>) -> protocol::ax25::Frame {
        let raw = wire
            .recv_timeout(Duration::from_secs(5))
            .expect("a frame on the wire");
        protocol::ax25::Addressed::parse(&raw)
            .expect("an AX.25 frame")
            .into_frame(Modulus::Mod8)
            .expect("mod 8")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_dama_slave_port_answers_a_master_only_in_the_turn_it_is_given() {
        let engine = dama_engine().await;
        let mut client = client(&engine).await;
        let _listener = client.listen(ax25_listen("NJ7P")).await.unwrap();
        engine.switch.route_frame(VHF, &master_sabm("N7LEM"));
        assert_eq!(
            *on_wire(&engine.wire).control(),
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            },
            "the SABM is a poll, and the UA answers it"
        );

        // Data the master sends without polling: the acknowledgment
        // waits for a turn, however long T2 is.
        engine
            .switch
            .route_frame(VHF, &master_data("N7LEM", 0, b"held"));
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(engine.wire.try_recv().is_err(), "nothing goes unpolled");

        engine.switch.route_frame(VHF, &master_poll("N7LEM", 0));
        assert_eq!(
            *on_wire(&engine.wire).control(),
            ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(1, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::Final),
            },
            "the turn takes the acknowledgment the master is owed"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_poll_on_one_link_gives_the_turn_to_every_link_of_the_port() {
        let engine = dama_engine().await;
        let mut client = client(&engine).await;
        let _listener = client.listen(ax25_listen("NJ7P")).await.unwrap();
        for master in ["N7LEM", "VK3XX"] {
            engine.switch.route_frame(VHF, &master_sabm(master));
            assert_eq!(
                on_wire(&engine.wire).control().to_owned(),
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    poll_final: PollFinal::Final(Final::Final),
                }
            );
        }

        // The second master's data waits, and the first master's poll
        // is what sends the answer to it.
        engine
            .switch
            .route_frame(VHF, &master_data("VK3XX", 0, b"held"));
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(engine.wire.try_recv().is_err(), "nothing goes unpolled");

        engine.switch.route_frame(VHF, &master_poll("N7LEM", 0));
        let mut answered: Vec<(station::Id, ControlField)> = Vec::new();
        for _ in 0..2 {
            let frame = on_wire(&engine.wire);
            answered.push((*frame.dst_id(), *frame.control()));
        }
        answered.sort_by_key(|(dst, _)| *dst);
        assert_eq!(
            answered,
            vec![
                (
                    id("N7LEM"),
                    ControlField::S {
                        kind: SupervisoryKind::Rr,
                        nr: Seq::new(0, Modulus::Mod8).unwrap(),
                        poll_final: PollFinal::Final(Final::Final),
                    }
                ),
                (
                    id("VK3XX"),
                    ControlField::S {
                        kind: SupervisoryKind::Rr,
                        nr: Seq::new(1, Modulus::Mod8).unwrap(),
                        poll_final: PollFinal::Final(Final::NotFinal),
                    }
                ),
            ],
            "the link polled answers the poll, and the other sends the \
             acknowledgment it owed"
        );
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_watcher_sees_frames_received_and_transmitted_and_stations_heard() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let mut watching = client
            .monitor(usession::MonitorRequest {
                heard: true,
                frames: true,
                ports: vec!["vhf".to_owned()],
                protocols: vec![],
                stations: vec![],
            })
            .await
            .unwrap()
            .into_inner();
        tokio::time::sleep(Duration::from_millis(50)).await;

        // A frame received: the monitor has it as it appeared, and
        // the station that sent it was heard, through a digipeater.
        let heard = protocol::ax25::Frame::ui(
            id("APRS"),
            id("N7LEM"),
            &[id("WIDE1-1")],
            Pid::NoLayer3,
            b"x",
        );
        let mut raw = heard.encode();
        raw[20] |= 0x80; // WIDE1-1 has repeated it
        engine.switch.route_frame(VHF, &raw);
        let event = tokio::time::timeout(Duration::from_secs(5), watching.message())
            .await
            .expect("the frame should be reported")
            .unwrap()
            .expect("an event");
        assert_eq!(
            event.event,
            Some(usession::event::Event::Frame(usession::MonitoredFrame {
                port: "vhf".to_owned(),
                src: Some(wire_station(&id("N7LEM"))),
                dst: Some(wire_station(&id("APRS"))),
                via: vec![wire_station(&id("WIDE1-1"))],
                frame: raw.clone(),
                at_unix_ms: match &event.event {
                    Some(usession::event::Event::Frame(f)) => f.at_unix_ms,
                    _ => 0,
                },
                transmitted: false,
                protocol: usession::FrameProtocol::Ax25 as i32,
            }))
        );
        let event = tokio::time::timeout(Duration::from_secs(5), watching.message())
            .await
            .expect("the station should be reported heard")
            .unwrap()
            .expect("an event");
        let Some(usession::event::Event::Heard(h)) = event.event else {
            panic!("expected Heard, got {:?}", event.event);
        };
        assert_eq!(h.station, Some(wire_station(&id("N7LEM"))));
        assert_eq!(h.port, "vhf");
        assert!(h.digipeated, "it reached us through WIDE1-1");

        // A frame transmitted: reported as ours.
        client
            .send_msg(SendMsgRequest {
                port: "vhf".to_owned(),
                addressing: Some(usession::send_msg_request::Addressing::Ax25(
                    usession::Ax25Datagram {
                        src: Some(wire_station(&id("NJ7P"))),
                        dst: Some(wire_station(&id("CQ"))),
                        via: vec![],
                        pid: None,
                    },
                )),
                payload: b"hello".to_vec(),
                ack: None,
            })
            .await
            .unwrap();
        let event = tokio::time::timeout(Duration::from_secs(5), watching.message())
            .await
            .expect("the transmitted frame should be reported")
            .unwrap()
            .expect("an event");
        let Some(usession::event::Event::Frame(f)) = event.event else {
            panic!("expected Frame, got {:?}", event.event);
        };
        assert!(f.transmitted);
        assert_eq!(f.src, Some(wire_station(&id("NJ7P"))));
        assert_eq!(f.dst, Some(wire_station(&id("CQ"))));
        assert_eq!(
            f.frame,
            protocol::ax25::Frame::ui(id("CQ"), id("NJ7P"), &[], Pid::NoLayer3, b"hello").encode()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_watcher_filtered_to_a_station_sees_only_that_stations_frames() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let mut watching = client
            .monitor(usession::MonitorRequest {
                heard: false,
                frames: true,
                ports: vec![],
                protocols: vec![],
                stations: vec![wire_station(&id("W1AW"))],
            })
            .await
            .unwrap()
            .into_inner();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let other = protocol::ax25::Frame::ui(id("APRS"), id("N7LEM"), &[], Pid::NoLayer3, b"not");
        engine.switch.route_frame(VHF, &other.encode());
        let wanted = protocol::ax25::Frame::ui(id("W1AW"), id("N7LEM"), &[], Pid::NoLayer3, b"yes");
        engine.switch.route_frame(VHF, &wanted.encode());
        let event = tokio::time::timeout(Duration::from_secs(5), watching.message())
            .await
            .expect("the frame to W1AW should be reported")
            .unwrap()
            .expect("an event");
        let Some(usession::event::Event::Frame(f)) = event.event else {
            panic!("expected Frame, got {:?}", event.event);
        };
        assert_eq!(
            f.frame,
            wanted.encode(),
            "the frame for nobody named was not reported"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_circuit_whose_client_went_away_is_no_longer_reported() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let (to_engine, circuit) = accepted_circuit(&engine, &mut client).await;
        let status = client.status(StatusRequest {}).await.unwrap().into_inner();
        assert_eq!(status.circuits.len(), 1, "the circuit is up");

        // The client goes away without a word: both halves of the RPC
        // are dropped.
        drop(to_engine);
        drop(circuit);

        // The engine ends the link, and forgets the circuit.
        wait_for(&engine.wire, |f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Disc,
                    ..
                }
            )
        });
        let forgotten = async {
            loop {
                let status = client.status(StatusRequest {}).await.unwrap().into_inner();
                if status.circuits.is_empty() {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let status = tokio::time::timeout(Duration::from_secs(5), forgotten)
            .await
            .expect("a circuit whose client is gone should leave Status");
        assert_eq!(status.circuits.len(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_accept_that_is_given_up_leaves_the_next_call_for_the_next_accept() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let listener = client
            .listen(ax25_listen("NJ7P"))
            .await
            .unwrap()
            .into_inner()
            .listener;

        // An Accept waits for a call that does not come, and the client
        // gives up on it.
        let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener,
                })),
            })
            .await
            .unwrap();
        let given_up = tokio::time::timeout(
            Duration::from_millis(200),
            client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
        )
        .await;
        assert!(given_up.is_err(), "no call has come, so the accept waits");
        drop(to_engine);
        // The give-up reaches the engine as a stream reset, a moment
        // after the client drops it.  A call in that moment is a real
        // race; this spec is about a call that comes after.
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Now a call comes and speaks.  Nobody is accepting, so it
        // waits in the backlog; the accept that was given up must not
        // take it.
        engine.switch.route_frame(VHF, &sabm());
        wait_for(&engine.wire, |f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                }
            )
        });
        engine
            .switch
            .route_frame(VHF, &first_text("NJ7P", "N7LEM", Modulus::Mod8));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let status = client.status(StatusRequest {}).await.unwrap().into_inner();
        assert_eq!(status.listeners.len(), 1);
        assert_eq!(
            status.listeners[0].pending, 1,
            "the call is still waiting to be taken"
        );

        // A fresh Accept takes it.
        let (to_engine, from_client) = tokio::sync::mpsc::channel(1);
        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener,
                })),
            })
            .await
            .unwrap();
        let mut circuit = tokio::time::timeout(
            Duration::from_secs(5),
            client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
        )
        .await
        .expect("the fresh accept should return the waiting call")
        .unwrap()
        .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Established should arrive")
            .unwrap()
            .expect("Established");
        assert!(
            matches!(
                first.message,
                Some(usession::from_engine::Message::Established(_))
            ),
            "expected Established, got {:?}",
            first.message
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn accepting_on_a_listener_that_does_not_exist_fails_as_no_such_listener() {
        let engine = engine().await;
        let mut client = client(&engine).await;

        let (to_engine, from_client) = tokio::sync::mpsc::channel(4);
        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Take(usession::Take {
                    listener: 999,
                })),
            })
            .await
            .unwrap();
        let mut circuit = tokio::time::timeout(
            Duration::from_secs(5),
            client.accept(tokio_stream::wrappers::ReceiverStream::new(from_client)),
        )
        .await
        .expect("an unknown listener must be refused, not waited on")
        .unwrap()
        .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Failed should arrive at once")
            .unwrap()
            .expect("Failed");
        let Some(usession::from_engine::Message::Failed(failed)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(failed.reason, FailureReason::NoSuchListener as i32);
        assert_eq!(failed.detail, "no such listener: 999");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_on_a_protocol_the_engine_does_not_speak_fails_as_not_supported() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let (_to_engine, from_client) = tokio::sync::mpsc::channel(1);
        _to_engine
            .send(usession::Outbound {
                message: Some(usession::outbound::Message::Endpoint(usession::Endpoint {
                    endpoint: Some(usession::endpoint::Endpoint::Netrom(
                        usession::NetromEndpoint {
                            dst: Some(wire_station(&id("W1AW"))),
                            user: Some(wire_station(&id("N7LEM"))),
                        },
                    )),
                })),
            })
            .await
            .unwrap();
        let mut circuit = client
            .connect(tokio_stream::wrappers::ReceiverStream::new(from_client))
            .await
            .unwrap()
            .into_inner();
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Failed should arrive at once")
            .unwrap()
            .expect("Failed");
        let Some(usession::from_engine::Message::Failed(failed)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(failed.reason, FailureReason::NotSupported as i32);
        assert_eq!(failed.detail, "this node does no NET/ROM");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_the_peer_refuses_fails_as_refused() {
        let engine = engine().await;
        let mut client = client(&engine).await;

        // The XID first; the peer says DM, which is a station with no
        // XID in it, so the SABM follows; DM again, and that is the
        // peer refusing the link.  Connect answers only once the link
        // has, so the peer is a thread.
        let peer = {
            let wire = engine.wire.clone();
            let switch = engine.switch.clone();
            std::thread::spawn(move || {
                for kind in [UnnumberedKind::Xid, UnnumberedKind::Sabm] {
                    wait_for(
                        &wire,
                        |f| matches!(f.control(), ControlField::U { kind: k, .. } if *k == kind),
                    );
                    switch.route_frame(
                        VHF,
                        &protocol::ax25::Frame::response_u(
                            id("NJ7P"),
                            id("W1AW"),
                            UnnumberedKind::Dm,
                            protocol::ax25::frame::Final::Final,
                        )
                        .encode(),
                    );
                }
            })
        };
        let (_to_engine, mut circuit) = connect_ax25(&mut client, "W1AW", "NJ7P", None).await;
        peer.join().unwrap();
        let first = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Failed should arrive once the peer has refused")
            .unwrap()
            .expect("Failed");
        let Some(usession::from_engine::Message::Failed(failed)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(failed.reason, FailureReason::Refused as i32);
        assert_eq!(failed.detail, "");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_to_a_station_already_linked_with_a_session_fails_as_already_linked() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let (_to_engine, _circuit) = accepted_circuit(&engine, &mut client).await;

        // N7LEM is linked to NJ7P and a session is on the link; a
        // call out to N7LEM as NJ7P would be a second session on it.
        let (_to_peer, mut second) = connect_ax25(&mut client, "N7LEM", "NJ7P", None).await;
        let first = tokio::time::timeout(Duration::from_secs(5), second.message())
            .await
            .expect("Failed should arrive at once")
            .unwrap()
            .expect("Failed");
        let Some(usession::from_engine::Message::Failed(failed)) = first.message else {
            panic!("expected Failed, got {:?}", first.message);
        };
        assert_eq!(failed.reason, FailureReason::AlreadyLinked as i32);
        assert_eq!(failed.detail, "");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_client_that_says_disconnect_hears_close() {
        let engine = engine().await;
        let mut client = client(&engine).await;
        let (to_engine, mut circuit) = accepted_circuit(&engine, &mut client).await;

        to_engine
            .send(Inbound {
                message: Some(usession::inbound::Message::Disconnect(
                    usession::Disconnect {},
                )),
            })
            .await
            .unwrap();

        // The link sends DISC, the peer answers UA, and the client is
        // told the circuit closed normally.
        wait_for(&engine.wire, |f| {
            matches!(
                f.control(),
                ControlField::U {
                    kind: UnnumberedKind::Disc,
                    ..
                }
            )
        });
        engine.switch.route_frame(
            VHF,
            &protocol::ax25::Frame::response_u(
                id("NJ7P"),
                id("N7LEM"),
                UnnumberedKind::Ua,
                protocol::ax25::frame::Final::Final,
            )
            .encode(),
        );
        let last = tokio::time::timeout(Duration::from_secs(5), circuit.message())
            .await
            .expect("Close should arrive")
            .unwrap()
            .expect("Close");
        let Some(usession::from_engine::Message::Close(close)) = last.message else {
            panic!("expected Close, got {:?}", last.message);
        };
        assert_eq!(close.reason, usession::CloseReason::Normal as i32);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_ports_the_engine_offers_are_reported() {
        let engine = engine().await;
        let mut client = client(&engine).await;

        let ports = client.ports(PortsRequest {}).await.unwrap().into_inner();
        assert_eq!(
            ports.ports,
            [
                usession::Port {
                    name: "vhf".into(),
                    station: Some(wire_station(&id("NJ7P"))),
                    modem: "tw".into(),
                    channel: "2m".into(),
                },
                // The loopback is a port a caller reaches the station
                // over, so it is one the engine offers.  No modem and
                // no channel: nothing is transmitted on it.
                usession::Port {
                    name: "LOCAL".into(),
                    station: Some(wire_station(&id("NJ7P"))),
                    modem: String::new(),
                    channel: String::new(),
                }
            ]
        );
    }
}
