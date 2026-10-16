// SPDX-License-Identifier: ISC

//! Serving sessions to the session daemon.
//!
//! packetd is the server and the session daemon the client.  `Listen`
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
//! Design: sessiond's `docs/sessiond/design/session-interface.md`.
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

mod advertised;

use std::collections::BTreeMap;
use std::num::{NonZeroU16, NonZeroUsize};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use tokio_stream::{Stream, StreamExt};
use tonic::transport::server::Connected;

use urf::listen::{Connection, connection_of};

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

use urf::types::netrom::Alias;
use urf::types::netrom::routing::Quality;
use urf::types::station;
use urf_protocol::ax25::Pid;

use crate::listener::{self, Address, Kind, Ports};
use crate::port;
use crate::rose;
use crate::router;
use crate::session::{self, Received};
use crate::switch;
use advertised::{Advertised, Advertisement, Change};
use urf::types::arngll::HamAddr;

use packet_api::packet_server::Packet;
use packet_api::{
    CircuitStatus, CloseReply, CloseRequest, Established, Failed, FailureReason, FromEngine,
    Inbound, ListenReply, ListenRequest, ListenerStatus, Message, Outbound, Port, PortsReply,
    PortsRequest, RecvMsgRequest, RoutesReply, RoutesRequest, SendMsgReply, SendMsgRequest,
    StatusReply, StatusRequest,
};

/// The stream every circuit RPC returns.
type CircuitStream = Pin<Box<dyn Stream<Item = Result<FromEngine, Status>> + Send>>;

/// The ends of a circuit, however it came to be: what Established
/// says of it, and what Status reports.
#[derive(Clone, Copy)]
struct Ends {
    protocol: Kind,
    /// The distant end.
    remote: Address,
    /// This end: what the caller dialled, or the address a call was
    /// placed from.
    local: Address,
    /// The operator behind the circuit, where the protocol names one
    /// apart from its addresses.
    user: Option<station::Id>,
    /// The port a link is on, or a circuit's frames arrived on; a
    /// circuit this node placed has none.
    port: Option<port::Id>,
}

/// A circuit that is up, as `Status` reports it.
#[derive(Clone, Copy)]
struct Live {
    ends: Ends,
    opened_unix_ms: i64,
    inbound: bool,
}

/// One accepted connection's socket, and the connection's identity.
///
/// hyper owns it for as long as the connection lasts and drops it
/// when the connection ends, whichever end ended it.  That drop is
/// the engine's word that the client is gone: everything the
/// connection owned goes with it.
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
    /// The connections accepted from `listener`, each knowing itself.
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

/// The session interface, as packetd serves it.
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
    advertised: std::sync::Mutex<Advertised>,
    next_circuit: AtomicU64,
    /// What measures how long an ARNGLL send awaits its acknowledgment.
    ack_timer: Box<dyn crate::acks::Timer>,
    objects: crate::objects::Handle,
}

struct ListenerEntry {
    id: listener::Id,
    calls: listener::Calls,
}

/// How many calls a listener holds when the client does not say, or
/// says none.
const DEFAULT_BACKLOG: NonZeroUsize = NonZeroUsize::new(8).unwrap();

const GRACE: std::time::Duration = std::time::Duration::from_secs(30);

impl Service {
    pub(crate) fn new(
        switch: switch::Handle,
        router: Option<router::Handle>,
        rose: Option<rose::Handle>,
    ) -> Self {
        Self::with_ack_timer(switch, router, rose, crate::acks::Tokio)
    }

    /// A service whose ARNGLL sends are timed by `ack_timer`.
    pub(crate) fn with_ack_timer(
        switch: switch::Handle,
        router: Option<router::Handle>,
        rose: Option<rose::Handle>,
        ack_timer: impl crate::acks::Timer + 'static,
    ) -> Self {
        Self::with_timers(switch, router, rose, ack_timer, crate::acks::Tokio)
    }

    pub(crate) fn with_timers(
        switch: switch::Handle,
        router: Option<router::Handle>,
        rose: Option<rose::Handle>,
        ack_timer: impl crate::acks::Timer + 'static,
        grace_timer: impl crate::acks::Timer + 'static,
    ) -> Self {
        let objects = crate::objects::start(
            crate::objects::Instance::random().unwrap_or(crate::objects::Instance([0; 16])),
            crate::objects::Key::random().unwrap_or(crate::objects::Key([0; 64])),
            GRACE,
            Arc::new(grace_timer),
        );
        Self {
            inner: Arc::new(Inner {
                switch,
                router,
                rose,
                listeners: std::sync::Mutex::new(BTreeMap::new()),
                circuits: std::sync::Mutex::new(BTreeMap::new()),
                advertised: std::sync::Mutex::new(Advertised::default()),
                next_circuit: AtomicU64::new(1),
                ack_timer: Box::new(ack_timer),
                objects,
            }),
        }
    }
}

impl Service {
    fn offered(&self) -> crate::v1::Offered {
        crate::v1::Offered {
            netrom: self.router.is_some(),
            rose: self.rose.is_some(),
            arngll: self.switch.port_list().iter().any(|port| port.id != port::LOCAL),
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
        address: Address,
        wanted: &[packet_api::Advertisement],
    ) -> Result<Option<Advertisement>, Status> {
        if wanted.is_empty() {
            return Ok(None);
        }
        let Address::Station(callsign) = address else {
            return Err(Status::invalid_argument("an advertisement needs a station to advertise"));
        };
        let aliases = wanted.iter().map(Self::aliased).collect::<Result<_, _>>()?;
        Ok(Some(Advertisement { station: callsign, aliases }))
    }

    fn aliased(wanted: &packet_api::Advertisement) -> Result<(Alias, Quality), Status> {
        let text = wanted.alias.as_ref().map_or("", |a| a.alias.as_str());
        let alias = Alias::new(text).ok_or_else(|| {
            Status::invalid_argument(format!("{text:?} is not an alias (1 to 6 characters)"))
        })?;
        let quality =
            u8::try_from(wanted.quality).ok().and_then(Quality::new).ok_or_else(|| {
                Status::invalid_argument(format!("{} is not a quality (1-255)", wanted.quality))
            })?;
        Ok((alias, quality))
    }

    fn calls(&self, connection: Connection, listener: u64) -> Option<(listener::Calls, Kind)> {
        let (id, calls) = self
            .lock_listeners()
            .get(&(connection, listener))
            .map(|entry| (entry.id, entry.calls.clone()))?;
        let kind = self.switch.listeners().describe(id)?.kind;
        Some((calls, kind))
    }

    fn close(&self, entry: &ListenerEntry) {
        self.switch.listeners().remove(entry.id);
        entry.calls.close();
        self.release(entry.id);
    }

    fn unheld(&self, key: u64) -> Result<Response<CloseReply>, Status> {
        let id = listener::Id(key);
        let closed = self.switch.listeners().issued(id)
            && !self.lock_listeners().values().any(|entry| entry.id == id);
        closed
            .then(|| Response::new(CloseReply {}))
            .ok_or_else(|| Status::not_found(format!("no such listener: {key}")))
    }

    fn lock_listeners(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<(Connection, u64), ListenerEntry>> {
        self.listeners.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A client's connection has ended: what it owned goes with it.
    fn connection_lost(&self, connection: Connection) {
        self.objects.connection_lost(connection);
        let gone: Vec<ListenerEntry> = {
            let mut table = self.lock_listeners();
            let keys: Vec<_> =
                table.range((connection, 0)..=(connection, u64::MAX)).map(|(k, _)| *k).collect();
            keys.into_iter().filter_map(|k| table.remove(&k)).collect()
        };
        for entry in gone {
            self.close(&entry);
            info!(
                connection = %connection,
                listener = entry.id.0,
                "listener closed with its connection"
            );
        }
    }

    fn lock_circuits(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Live>> {
        self.circuits.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn lock_advertised(&self) -> std::sync::MutexGuard<'_, Advertised> {
        self.advertised.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn advertise(&self, listener: listener::Id, advertisement: Advertisement) {
        let mut advertised = self.lock_advertised();
        self.tell(advertised.hold(listener, advertisement));
    }

    /// A listener's advertisements go with it.
    fn release(&self, listener: listener::Id) {
        let mut advertised = self.lock_advertised();
        self.tell(advertised.release(listener));
    }

    fn tell(&self, changes: Vec<Change>) {
        if let Some(router) = &self.router {
            for change in changes {
                change.tell(router);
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
        session::Closed::InternodeLink => {
            (FailureReason::AlreadyLinked, "the link to that station is an internode link")
        }
        session::Closed::Busy => (FailureReason::Busy, ""),
        // No reason names a shutdown; the detail does.
        session::Closed::EngineShutdown => (FailureReason::Unspecified, "engine shutting down"),
    }
}

fn not_placed(why: router::NotPlaced, node: station::Id) -> (FailureReason, String) {
    match why {
        router::NotPlaced::NoRoute => (FailureReason::NoRoute, format!("no route to {node}")),
        router::NotPlaced::Full => {
            (FailureReason::EngineFull, "every NET/ROM circuit name is in use".to_string())
        }
    }
}

// ---------------------------------------------------------------------------
// Wire types in, parsed types out
// ---------------------------------------------------------------------------

/// Parse a station from the wire, saying which field was wrong.
fn station_of(s: &packet_api::Station, field: &str) -> Result<station::Id, Status> {
    station::Id::try_from(s).map_err(|e| Status::invalid_argument(format!("{field}: {e}")))
}

/// An address on the wire.  `Any` names nothing and is not sent as
/// an address; a listener's `Any` is an unset field.
fn wire_address(address: Address) -> packet_api::Address {
    packet_api::Address {
        address: match address {
            Address::Station(id) => {
                Some(packet_api::address::Address::Station(packet_api::Station::from(id)))
            }
            Address::X121(x) => {
                Some(packet_api::address::Address::X121(packet_api::X121 { address: x.digits() }))
            }
            Address::Any => None,
        },
    }
}

/// A listener's address as `Status` reports it: unset for `Any`.
fn wire_listen_address(address: Address) -> Option<packet_api::Address> {
    match address {
        Address::Any => None,
        named => Some(wire_address(named)),
    }
}

/// Parse a HAM-64 address from the wire, saying which field was wrong.
fn ham_of(address: Option<&packet_api::HamAddress>, field: &str) -> Result<HamAddr, Status> {
    let address = address.ok_or_else(|| Status::invalid_argument(format!("no {field}")))?;
    HamAddr::try_from_callsign(&address.address)
        .map_err(|e| Status::invalid_argument(format!("{field}: {e}")))
}

/// A datagram heard, as the wire has it.
/// The port `id` names on the wire: its name, or its number for one
/// the switch no longer offers.
fn wire_port(switch: &switch::Handle, id: port::Id) -> String {
    switch.port_name(id).unwrap_or_else(|| port::Name::of_unknown(id)).to_string()
}

fn wire_message(switch: &switch::Handle, d: crate::datagram::Datagram) -> Message {
    let addressing = match d.addressing {
        crate::datagram::Addressing::Ax25 { src, dst, via, pid } => {
            packet_api::message::Addressing::Ax25(packet_api::Ax25Datagram {
                src: Some(packet_api::Station::from(src)),
                dst: Some(packet_api::Station::from(dst)),
                via: via.iter().copied().map(packet_api::Station::from).collect(),
                pid: Some(u32::from(pid.to_byte())),
            })
        }
        crate::datagram::Addressing::Arngll { src, dst, relay } => {
            packet_api::message::Addressing::Arngll(packet_api::ArngllDatagram {
                src: Some(packet_api::HamAddress { address: src.to_callsign() }),
                dst: Some(packet_api::HamAddress { address: dst.to_callsign() }),
                relay: relay
                    .map(|(relay, _)| packet_api::HamAddress { address: relay.to_callsign() }),
                direction: relay.map_or(packet_api::Direction::Unspecified, |(_, direction)| {
                    match direction {
                        protocol::arngll::Direction::Inbound => packet_api::Direction::Inbound,
                        protocol::arngll::Direction::Outbound => packet_api::Direction::Outbound,
                    }
                }) as i32,
            })
        }
    };
    Message {
        port: wire_port(switch, d.port),
        addressing: Some(addressing),
        payload: d.payload.to_vec(),
        at_unix_ms: d.at_unix_ms,
    }
}

fn read_of(f: &crate::monitor::Frame) -> packet_api::MonitoredFrame {
    let parsed = f.parsed.as_ref();
    packet_api::MonitoredFrame {
        via: f.via.iter().map(|&(hop, _)| packet_api::Station::from(hop)).collect(),
        via_repeated: f.via.iter().map(|&(_, repeated)| repeated).collect(),
        control: parsed.map(|p| packet_api::Ax25Control::from(p.control())),
        pid: parsed.and_then(protocol::ax25::Frame::pid).map(|pid| u32::from(pid.to_byte())),
        info: parsed.map(|p| p.info().to_vec()).unwrap_or_default(),
        ..Default::default()
    }
}

/// A monitor event, as the wire has it.
fn wire_event(switch: &switch::Handle, event: crate::monitor::Event) -> packet_api::Event {
    let event = match event {
        crate::monitor::Event::Frame(f) => {
            packet_api::event::Event::Frame(packet_api::MonitoredFrame {
                port: wire_port(switch, f.port),
                src: f.src.map(packet_api::Station::from),
                dst: f.dst.map(packet_api::Station::from),
                frame: f.raw.to_vec(),
                at_unix_ms: f.at_unix_ms,
                transmitted: f.transmitted,
                protocol: wire_frame_protocol(f.protocol) as i32,
                modulus: wire_modulus(f.modulus) as i32,
                ..read_of(&f)
            })
        }
        crate::monitor::Event::Heard(h) => packet_api::event::Event::Heard(packet_api::Heard {
            station: Some(packet_api::Station::from(h.station)),
            port: wire_port(switch, h.port),
            at_unix_ms: h.at_unix_ms,
            digipeated: h.digipeated,
        }),
    };
    packet_api::Event { event: Some(event) }
}

#[derive(Debug, Clone, Copy, Default)]
struct Asked {
    paclen: Option<NonZeroU16>,
    outstanding: bool,
}

fn asked_of(paclen: Option<u32>, outstanding: bool) -> Result<Asked, Status> {
    let paclen = paclen
        .map(|n| {
            u16::try_from(n).ok().and_then(NonZeroU16::new).ok_or_else(|| {
                Status::invalid_argument(format!("paclen {n} is not a packet length: 1 to 65535"))
            })
        })
        .transpose()?;
    Ok(Asked { paclen, outstanding })
}

fn wire_outstanding(outstanding: session::Outstanding) -> FromEngine {
    FromEngine {
        message: Some(packet_api::from_engine::Message::Outstanding(packet_api::Outstanding {
            unsent: u32::try_from(outstanding.unsent).unwrap_or(u32::MAX),
            unacked: u32::from(outstanding.unacked),
            tries: u32::from(outstanding.tries),
        })),
    }
}

fn ax25_call(ax25: &packet_api::Ax25Endpoint) -> Result<(station::Id, station::Id, Asked), Status> {
    let dst = station_of(
        ax25.dst.as_ref().ok_or_else(|| Status::invalid_argument("no station called"))?,
        "dst",
    )?;
    let src = station_of(
        ax25.src.as_ref().ok_or_else(|| Status::invalid_argument("no source address"))?,
        "src",
    )?;
    Ok((dst, src, asked_of(ax25.paclen, ax25.report_outstanding)?))
}

/// Parse an X.121 address from the wire, saying which field was wrong.
fn x121_of(x: &packet_api::X121, field: &str) -> Result<urf::types::rose::Address, Status> {
    urf::types::rose::Address::parse_str(&x.address)
        .map_err(|e| Status::invalid_argument(format!("{field}: {e}")))
}

/// What a monitored frame belongs to, on the wire.
fn wire_frame_protocol(protocol: crate::monitor::Protocol) -> packet_api::FrameProtocol {
    match protocol {
        crate::monitor::Protocol::Ax25 => packet_api::FrameProtocol::Ax25,
        crate::monitor::Protocol::Netrom => packet_api::FrameProtocol::Netrom,
        crate::monitor::Protocol::Rose => packet_api::FrameProtocol::Rose,
        crate::monitor::Protocol::Arngll => packet_api::FrameProtocol::Arngll,
    }
}

fn wire_modulus(modulus: Option<urf_protocol::ax25::Modulus>) -> packet_api::Modulus {
    match modulus {
        None => packet_api::Modulus::Unspecified,
        Some(urf_protocol::ax25::Modulus::Mod8) => packet_api::Modulus::Mod8,
        Some(urf_protocol::ax25::Modulus::Mod128) => packet_api::Modulus::Mod128,
    }
}

/// The protocol a listener's kind is on the wire.
fn wire_protocol(kind: Kind) -> packet_api::Protocol {
    match kind {
        Kind::Ax25 => packet_api::Protocol::Ax25,
        Kind::Netrom => packet_api::Protocol::Netrom,
        Kind::Inp3 => packet_api::Protocol::Inp3,
        Kind::Rose => packet_api::Protocol::Rose,
    }
}

/// A circuit that could not be opened: the stream says why, and ends.
fn refused(reason: FailureReason, detail: impl Into<String>) -> Response<CircuitStream> {
    Response::new(Box::pin(tokio_stream::once(Ok(failed(reason, detail)))) as CircuitStream)
}

/// What a listen asks for, read from its protocol.
struct Listened {
    kind: Kind,
    address: Address,
    ports: Ports,
    advertise: Option<Advertisement>,
}

impl Service {
    /// The protocol, address and ports a listen names, and what it
    /// asks the router to advertise.
    fn listened(&self, what: packet_api::listen_request::Listen) -> Result<Listened, Status> {
        let station_or_any = |station: Option<&packet_api::Station>| -> Result<Address, Status> {
            Ok(match station {
                Some(s) => Address::Station(station_of(s, "station")?),
                None => Address::Any,
            })
        };
        let mut advertise = None;
        let (kind, address, ports) = match what {
            packet_api::listen_request::Listen::Ax25(ax25) => {
                let ports = ax25
                    .ports
                    .iter()
                    .map(|p| port_named(&self.switch, p))
                    .collect::<Result<Vec<_>, _>>()?;
                (Kind::Ax25, station_or_any(ax25.station.as_ref())?, Ports::named(ports))
            }
            packet_api::listen_request::Listen::Netrom(netrom) => {
                let address = station_or_any(netrom.station.as_ref())?;
                advertise = Inner::advertisements(address, &netrom.advertise)?;
                (Kind::Netrom, address, Ports::Every)
            }
            packet_api::listen_request::Listen::Inp3(inp3) => {
                let address = station_or_any(inp3.station.as_ref())?;
                advertise = Inner::advertisements(address, &inp3.advertise)?;
                (Kind::Inp3, address, Ports::Every)
            }
            packet_api::listen_request::Listen::Rose(rose) => {
                let address = match rose.address.as_ref() {
                    Some(x) => Address::X121(x121_of(x, "address")?),
                    None => Address::Any,
                };
                (Kind::Rose, address, Ports::Every)
            }
            packet_api::listen_request::Listen::Telnet(_)
            | packet_api::listen_request::Listen::Ssh(_) => {
                return Err(Status::unimplemented(
                    "packetd speaks the radio protocols; telnet and SSH are sessiond's to serve",
                ));
            }
        };
        Ok(Listened { kind, address, ports, advertise })
    }

    /// A listen is a client saying what it serves, so it is answered
    /// against what this engine runs: a protocol the node does not do
    /// cannot be served.
    fn served_here(&self, kind: Kind) -> Result<(), Status> {
        match kind {
            Kind::Netrom | Kind::Inp3 if self.router.is_none() => Err(Status::unimplemented(
                "this engine does not do NET/ROM: no router is configured",
            )),
            Kind::Rose if self.rose.is_none() => {
                Err(Status::unimplemented("this engine does not do ROSE: no ROSE is configured"))
            }
            _ => Ok(()),
        }
    }

    /// Place an AX.25 call as a client asks: on the port it names or
    /// wherever the source is one of ours, or over the loopback to an
    /// address this station answers at.
    async fn connect_ax25(
        &self,
        ax25: packet_api::Ax25Endpoint,
        requests: Streaming<Outbound>,
    ) -> Result<Response<CircuitStream>, Status> {
        let (dst, src, asked) = ax25_call(&ax25)?;
        let named = match ax25.port.as_deref() {
            None => None,
            Some(name) => match self.switch.port_named(name) {
                Some(id) => Some(id),
                None => {
                    return Ok(refused(
                        FailureReason::NoSuchPort,
                        format!("no port named {name:?}"),
                    ));
                }
            },
        };
        let local = match self.local_for(src, dst, named) {
            Ok(local) => local,
            Err(detail) => return Ok(refused(FailureReason::NoSuchPort, detail)),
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
                return Ok(refused(FailureReason::EngineFull, detail));
            }
        };

        self.placed(
            Placed {
                ends: Ends {
                    protocol: Kind::Ax25,
                    remote: Address::Station(dst),
                    local: Address::Station(src),
                    user: None,
                    port: Some(port_id),
                },
                session,
                asked,
            },
            requests,
        )
        .await
    }

    /// The identity a call is placed under, or why no port answers
    /// for it.  The source is an address of this station, or, on a
    /// port the call names, an operator's callsign the call is placed
    /// for.
    fn local_for(
        &self,
        src: station::Id,
        dst: station::Id,
        named: Option<port::Id>,
    ) -> Result<crate::switch::Identity, String> {
        match (self.switch.identity(src, named), named) {
            (Some(ours), _) => Ok(ours),
            (None, Some(port)) => {
                self.switch.operator(src, port).ok_or_else(|| format!("no port {port}"))
            }
            // A call to an address we answer at is served over the
            // loopback, where there is no port for a source to belong
            // to.  It is placed for whoever asked, under their own
            // callsign, which is what the far end wants to know.
            (None, None) if self.switch.answers_at(crate::listener::Address::Station(dst)) => {
                Ok(crate::switch::Identity::on_loopback(src))
            }
            (None, None) => Err(format!("no port answers to {src}")),
        }
    }
}

fn failed(reason: FailureReason, detail: impl Into<String>) -> FromEngine {
    FromEngine {
        message: Some(packet_api::from_engine::Message::Failed(Failed {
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
        Received::Data { data, .. } => {
            FromEngine { message: Some(packet_api::from_engine::Message::Data(data.to_vec())) }
        }
        Received::Reset(why) => FromEngine {
            message: Some(packet_api::from_engine::Message::Reset(packet_api::Reset {
                reason: match why {
                    session::Reset::Remote => packet_api::ResetReason::Remote,
                } as i32,
                detail: String::new(),
            })),
        },
        Received::Lost(why) => FromEngine {
            message: Some(packet_api::from_engine::Message::Loss(packet_api::Loss {
                reason: loss_reason(why) as i32,
                detail: String::new(),
            })),
        },
        Received::Closed(why) => FromEngine {
            message: Some(packet_api::from_engine::Message::Close(packet_api::Close {
                reason: match why {
                    session::Closed::Normal => packet_api::CloseReason::Normal,
                    session::Closed::Timeout => packet_api::CloseReason::Timeout,
                    session::Closed::LinkFailure | session::Closed::NoRoute => {
                        packet_api::CloseReason::LinkFailure
                    }
                    session::Closed::AlreadyLinked
                    | session::Closed::InternodeLink
                    | session::Closed::Busy => packet_api::CloseReason::RemoteBusy,
                    session::Closed::EngineShutdown => packet_api::CloseReason::EngineShutdown,
                } as i32,
                detail: String::new(),
            })),
        },
    }
}

/// A loss as the far end should see it.
fn loss_reason(why: session::Loss) -> packet_api::LossReason {
    match why {
        session::Loss::Decompression => packet_api::LossReason::Decompression,
        session::Loss::BoundExceeded => packet_api::LossReason::BoundExceeded,
        session::Loss::Interleaved => packet_api::LossReason::Interleaved,
        session::Loss::Reassembly => packet_api::LossReason::Reassembly,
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
///
/// The pump outlives the response stream: what the client sent before
/// it went, its Disconnect too, is the link's (ukza-831.99).  It ends
/// with the request stream, however that ends, or when the link lets
/// go, so it cannot outlive both the client and the link.  The stream's
/// end is the client hanging up, as its Disconnect is, and the link's
/// goodbye waits for the peer to take what the client wrote; hyper
/// reads a reset as the end of the body, so a reset is too.  A stream
/// that breaks is a client gone without a word: the pump lets go of
/// the link, which is what the link hears, and it comes down at once.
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
                        Ok(Err(_)) | Err(_) => return,
                    }
                }
                // The client is done with the circuit and says so
                // before it ends its stream.  The link comes down once
                // the peer has taken what the client wrote before it;
                // the stream is held open until the client ends it,
                // since dropping it would reset the RPC before the
                // client hears Close.
                Ok(FromClient::Done) => {
                    let writer = writer.clone();
                    let _ = tokio::task::spawn_blocking(move || writer.disconnect()).await;
                    while requests.next().await.is_some() {}
                    return;
                }
                Err(_) => return,
            }
        }
        let _ = tokio::task::spawn_blocking(move || writer.disconnect()).await;
    })
}

/// A circuit's place in the engine, held for as long as its stream
/// lives.
///
/// The response stream owns it, so the circuit leaves `Status` when
/// the stream ends, however it ends: a Close from the link, or the
/// client going away, which drops the stream where it waits and runs
/// nothing after.
struct Circuit {
    engine: Arc<Inner>,
    id: u64,
}

impl Circuit {
    /// Put `live` in the table under `id` until this is dropped.
    fn open(engine: Arc<Inner>, id: u64, live: Live) -> Self {
        engine.lock_circuits().insert(id, live);
        Circuit { engine, id }
    }
}

impl Drop for Circuit {
    fn drop(&mut self) {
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
    counted: bool,
) -> CircuitStream {
    Box::pin(async_stream::stream! {
        let _circuit = circuit;
        yield Ok(established);
        let mut counts = counted.then(|| reader.outstanding());
        while let Some(out) = said(&mut reader, counts.as_mut()).await {
            let ends = matches!(
                out.message,
                Some(packet_api::from_engine::Message::Close(_))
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

async fn said(
    reader: &mut session::Reader,
    counts: Option<&mut tokio::sync::watch::Receiver<session::Outstanding>>,
) -> Option<FromEngine> {
    let Some(counts) = counts else {
        return reader.recv().await.map(from_engine);
    };
    tokio::select! {
        received = reader.recv() => received.map(from_engine),
        Ok(()) = counts.changed() => Some(wire_outstanding(*counts.borrow_and_update())),
    }
}

fn refusal_off_ax25(kind: Kind, asked: Asked) -> Option<&'static str> {
    if kind == Kind::Ax25 {
        return None;
    }
    if asked.paclen.is_some() {
        return Some("a paclen cuts the I frames of an AX.25 link");
    }
    asked.outstanding.then_some("the frames outstanding are counted on an AX.25 link")
}

/// The status of a send the port refused, and why.
fn not_sent(refused: &crate::security::NotSent) -> Status {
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
    /// The UI frame `ax25` addresses on `port_id`, the port named
    /// `port`, carrying `payload`.  The source must be an address of
    /// the port, as a call's must: this station sends as nobody else.
    fn ui_frame(
        &self,
        port_id: port::Id,
        port: &str,
        ax25: &packet_api::Ax25Datagram,
        payload: &[u8],
    ) -> Result<Bytes, Status> {
        let src = station_of(
            ax25.src.as_ref().ok_or_else(|| Status::invalid_argument("no source"))?,
            "src",
        )?;
        if self.switch.identity(src, Some(port_id)).is_none() {
            return Err(Status::invalid_argument(format!(
                "{src} is not an address of port {port}"
            )));
        }
        let dst = station_of(
            ax25.dst.as_ref().ok_or_else(|| Status::invalid_argument("no destination"))?,
            "dst",
        )?;
        let via = ax25.via.iter().map(|s| station_of(s, "via")).collect::<Result<Vec<_>, _>>()?;
        // Unset is no layer 3: text, APRS.
        let pid = match ax25.pid {
            None => Pid::NoLayer3,
            Some(byte) => Pid::from_byte(
                u8::try_from(byte)
                    .map_err(|_| Status::invalid_argument(format!("PID {byte} is not a byte")))?,
            ),
        };
        Ok(protocol::ax25::Frame::ui(dst, src, &via, pid, payload).encode())
    }

    /// Send an ARNGLL data frame as `info` has it on `mac`'s port,
    /// sealed when the port is secured.  One to a station asks for a
    /// MAC-level acknowledgment in that station's name and goes again,
    /// sealed anew, while none comes, as the port's retry policy says;
    /// unanswered on its last try, the send fails as unavailable.
    /// Broadcast and multicast go once and are not acknowledged.
    async fn send_arngll(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
    ) -> Result<Response<SendMsgReply>, Status> {
        let sealed = || mac.arngll_frame(info, payload).map_err(|e| not_sent(&e));
        let Some(from) = protocol::arngll::relay::acknowledger(info) else {
            self.switch.transmit_on_port(port_id, sealed()?);
            return Ok(Response::new(SendMsgReply { acknowledged: false, tries: 1 }));
        };
        self.send_arngll_until_acknowledged(port_id, from, mac.arngll().retry, sealed).await
    }

    /// Send what `sealed` seals on `port_id`, and again, sealed anew,
    /// while no acknowledgment comes `from` its station, as `retry`
    /// says.
    async fn send_arngll_until_acknowledged(
        &self,
        port_id: port::Id,
        from: HamAddr,
        retry: protocol::arngll::retry::Policy,
        sealed: impl Fn() -> Result<Bytes, Status>,
    ) -> Result<Response<SendMsgReply>, Status> {
        let mut transmit = protocol::arngll::retry::Transmit::first(retry);
        loop {
            let unanswered = match self.try_arngll(port_id, from, transmit, sealed()?).await {
                Ok(tries) => {
                    return Ok(Response::new(SendMsgReply {
                        acknowledged: true,
                        tries: tries.get(),
                    }));
                }
                Err(unanswered) => unanswered,
            };
            match unanswered.expired() {
                protocol::arngll::retry::Expired::Again(again) => transmit = again,
                protocol::arngll::retry::Expired::GaveUp { tries } => {
                    crate::metrics::record_frame_dropped("arngll_unacknowledged");
                    return Err(Status::unavailable(format!(
                        "no acknowledgment from {} after {tries} tries",
                        from.to_callsign()
                    )));
                }
            }
        }
    }

    /// Put `frame` on `port_id` as `transmit`'s try, and await its
    /// acknowledgment `from` the station it names: the tries the send
    /// took, or the try unanswered.
    async fn try_arngll(
        &self,
        port_id: port::Id,
        from: HamAddr,
        transmit: protocol::arngll::retry::Transmit,
        frame: Bytes,
    ) -> Result<std::num::NonZeroU32, protocol::arngll::retry::Awaiting> {
        let ack = protocol::arngll::relay::Ack {
            acs: protocol::arngll::relay::acknowledgment(&frame),
            from,
        };
        let awaited = self.switch.acks().expect(port_id, ack);
        self.switch.transmit_on_port(port_id, frame);
        let awaiting = transmit.sent();
        tokio::select! {
            biased;
            Ok(()) = awaited => {
                let tries = awaiting.acknowledged();
                info!(port = %port_id, from = %from.to_callsign(), tries = tries.get(),
                    "ARNGLL: acknowledged");
                return Ok(tries);
            }
            () = self.ack_timer.elapse(awaiting.ack_timeout()) => {}
        }
        self.switch.acks().forget(port_id, ack);
        debug!(port = %port_id, from = %from.to_callsign(), attempt = transmit.tries().get(),
            "ARNGLL: no acknowledgment");
        Err(awaiting)
    }
}

#[tonic::async_trait]
impl Packet for Service {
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
        let Listened { kind, address, ports, advertise } = self.listened(what)?;
        self.served_here(kind)?;

        let (id, calls) = self.switch.listeners().register(kind, address, ports, backlog);
        let key = id.0;
        if let Some(advertisement) = advertise {
            self.advertise(id, advertisement);
        }
        if kind == Kind::Ax25 {
            self.switch.offer_links_again();
        }
        self.lock_listeners().insert((connection, key), ListenerEntry { id, calls });
        info!(
            connection = %connection,
            listener = key,
            address = ?address,
            "listening"
        );
        Ok(Response::new(ListenReply { listener: key }))
    }

    async fn hangup(&self, request: Request<CloseRequest>) -> Result<Response<CloseReply>, Status> {
        let connection = connection_of(&request)?;
        let key = request.into_inner().listener;
        let entry = self.lock_listeners().remove(&(connection, key));
        match entry {
            Some(entry) => {
                self.close(&entry);
                info!(listener = key, "listener closed");
                Ok(Response::new(CloseReply {}))
            }
            None => self.unheld(key),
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
        let take = urf::listen::take(&mut requests).await?;

        let asked = asked_of(take.paclen, take.report_outstanding)?;
        let Some((calls, kind)) = self.calls(connection, take.listener) else {
            return Ok(refused(
                FailureReason::NoSuchListener,
                format!("no such listener: {}", take.listener),
            ));
        };
        if let Some(refusal) = refusal_off_ax25(kind, asked) {
            return Ok(refused(FailureReason::NotSupported, refusal));
        }

        debug!(listener = take.listener, "waiting for a caller");
        // Wait for a caller, or for the client to stop waiting.  A
        // handler is not canceled when its client gives the RPC up:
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
                return Err(urf::listen::given_up(over));
            }
        };

        let (ends, session) = answered(call);
        let (mut reader, writer) = session.split();
        already_up(&mut reader).await?;
        Ok(self.establish(ends, true, reader, writer, inbound_data(requests), asked))
    }

    type DialStream = CircuitStream;

    async fn dial(
        &self,
        request: Request<Streaming<Outbound>>,
    ) -> Result<Response<Self::DialStream>, Status> {
        let mut requests = request.into_inner();

        let first = requests
            .next()
            .await
            .transpose()?
            .and_then(|m| m.message)
            .ok_or_else(|| Status::invalid_argument("connect sent no address"))?;
        let packet_api::outbound::Message::Endpoint(endpoint) = first else {
            return Err(Status::invalid_argument("connect must begin with an address"));
        };
        match endpoint.endpoint {
            Some(packet_api::endpoint::Endpoint::Ax25(ax25)) => {
                self.connect_ax25(ax25, requests).await
            }
            Some(packet_api::endpoint::Endpoint::Netrom(netrom)) => {
                self.connect_netrom(netrom, requests).await
            }
            Some(packet_api::endpoint::Endpoint::Rose(rose)) => {
                self.connect_rose(rose, requests).await
            }
            // The same circuit; whose word the route is, the router says.
            Some(packet_api::endpoint::Endpoint::Inp3(inp3)) => {
                let netrom = packet_api::NetromEndpoint { dst: inp3.dst, user: inp3.user };
                self.connect_netrom(netrom, requests).await
            }
            None => Err(Status::invalid_argument("address names no protocol")),
        }
    }

    async fn ports(&self, _: Request<PortsRequest>) -> Result<Response<PortsReply>, Status> {
        Ok(Response::new(PortsReply {
            ports: self
                .switch
                .port_list()
                .into_iter()
                .map(|p| Port {
                    name: p.name.to_string(),
                    station: Some(packet_api::Station::from(p.station)),
                    modem: p.modem.to_string(),
                    channel: p.channel.to_string(),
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
                    address: wire_listen_address(described.address),
                    ports: described.ports.iter().map(|p| wire_port(&self.switch, p)).collect(),
                    backlog: u32::try_from(described.backlog.get()).unwrap_or(u32::MAX),
                    pending: u32::try_from(e.calls.waiting()).unwrap_or(u32::MAX),
                })
            })
            .collect();
        let circuits = self
            .lock_circuits()
            .iter()
            .map(|(id, live)| CircuitStatus {
                circuit_id: *id,
                protocol: wire_protocol(live.ends.protocol) as i32,
                remote: Some(wire_address(live.ends.remote)),
                local: Some(wire_address(live.ends.local)),
                port: live.ends.port.map(|p| wire_port(&self.switch, p)),
                opened_unix_ms: live.opened_unix_ms,
                inbound: live.inbound,
                user: live.ends.user.map(packet_api::Station::from),
            })
            .collect();
        Ok(Response::new(StatusReply { listeners, circuits }))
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
            Some(packet_api::send_msg_request::Addressing::Ax25(ax25)) => {
                self.ui_frame(port_id, &request.port, &ax25, &request.payload)?
            }
            Some(packet_api::send_msg_request::Addressing::Arngll(arngll)) => {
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
                return self.send_arngll(port_id, mac, &info, &request.payload).await;
            }
            None => return Err(Status::invalid_argument("no addressing")),
        };
        self.switch.transmit_on_port(port_id, frame);
        Ok(Response::new(SendMsgReply { acknowledged: false, tries: 1 }))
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
            .map(|&p| match packet_api::Datagram::try_from(p) {
                Ok(packet_api::Datagram::Ax25Ui) => Ok(crate::datagram::Protocol::Ax25Ui),
                Ok(packet_api::Datagram::Arngll) => Ok(crate::datagram::Protocol::Arngll),
                Ok(packet_api::Datagram::Unspecified) | Err(_) => {
                    Err(Status::invalid_argument(format!("{p} is not a datagram protocol")))
                }
            })
            .collect::<Result<_, _>>()?;
        let ports = request
            .ports
            .iter()
            .map(|p| port_named(&self.switch, p))
            .collect::<Result<Vec<_>, _>>()?;
        let switch = self.switch.clone();
        let heard = self
            .switch
            .datagrams()
            .subscribe(crate::datagram::Filter { protocols, ports: Ports::named(ports) });
        let stream = tokio_stream::wrappers::ReceiverStream::new(heard)
            .map(move |d| Ok(wire_message(&switch, d)));
        Ok(Response::new(Box::pin(stream)))
    }

    type MonitorStream = Pin<Box<dyn Stream<Item = Result<packet_api::Event, Status>> + Send>>;

    async fn monitor(
        &self,
        request: Request<packet_api::MonitorRequest>,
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
            .map(|&p| match packet_api::FrameProtocol::try_from(p) {
                Ok(packet_api::FrameProtocol::Ax25) => Ok(crate::monitor::Protocol::Ax25),
                Ok(packet_api::FrameProtocol::Netrom) => Ok(crate::monitor::Protocol::Netrom),
                Ok(packet_api::FrameProtocol::Rose) => Ok(crate::monitor::Protocol::Rose),
                Ok(packet_api::FrameProtocol::Arngll) => Ok(crate::monitor::Protocol::Arngll),
                Ok(packet_api::FrameProtocol::Unspecified) | Err(_) => {
                    Err(Status::invalid_argument(format!("{p} is not a frame protocol")))
                }
            })
            .collect::<Result<_, _>>()?;
        let stations =
            request.stations.iter().map(|s| station_of(s, "stations")).collect::<Result<_, _>>()?;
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
                    packet_api::Destination {
                        station: Some(packet_api::Station::from(d.station)),
                        alias: Some(packet_api::Alias { alias: d.alias.to_string() }),
                        neighbor: Some(packet_api::Station::from(d.neighbor)),
                        quality: u32::from(d.quality.get()),
                        obsolescence: u32::from(obsolescence),
                        port: wire_port(&self.switch, d.port),
                        hops,
                        rtt_ms,
                    }
                })
                .collect(),
            neighbors: table
                .neighbors
                .into_iter()
                .map(|n| packet_api::Neighbor {
                    station: Some(packet_api::Station::from(n.station)),
                    port: wire_port(&self.switch, n.port),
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
        netrom: packet_api::NetromEndpoint,
        requests: Streaming<Outbound>,
    ) -> Result<Response<CircuitStream>, Status> {
        let Some(router) = &self.router else {
            return Ok(refused(FailureReason::NotSupported, "this node does no NET/ROM"));
        };
        let dst = station_of(
            netrom.dst.as_ref().ok_or_else(|| Status::invalid_argument("no node called"))?,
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
                return Ok(refused(FailureReason::Unspecified, "the router is gone"));
            }
        };
        // Whose word the route is: the router says before it sends.
        let protocol = match routed.await {
            Ok(Ok(router::Routing::Inp3)) => Kind::Inp3,
            Ok(Ok(router::Routing::Netrom)) => Kind::Netrom,
            Ok(Err(why)) => {
                let (reason, detail) = not_placed(why, dst);
                return Ok(refused(reason, detail));
            }
            Err(_) => return Ok(refused(FailureReason::Unspecified, "the router is gone")),
        };
        self.placed(
            Placed {
                ends: Ends {
                    protocol,
                    remote: Address::Station(dst),
                    local: Address::Station(user),
                    user: Some(user),
                    port: None,
                },
                session,
                asked: Asked::default(),
            },
            requests,
        )
        .await
    }

    /// Finish a call this station placed: wait for it to come up, and
    /// give the client its circuit.
    ///
    /// Every protocol places its own way and arrives here, so what
    /// the client is told is said once.
    async fn placed(
        &self,
        placed: Placed,
        mut requests: Streaming<Outbound>,
    ) -> Result<Response<CircuitStream>, Status> {
        let Placed { ends, session, asked } = placed;
        let (mut reader, writer) = session.split();
        match came_up(ends.protocol, &mut reader, &writer, &mut requests).await {
            Ok(()) => {
                Ok(self.establish(ends, false, reader, writer, outbound_data(requests), asked))
            }
            Err(over) => over,
        }
    }

    /// A circuit that has come up, whichever end started it: the
    /// client is told what it is, and from here it is a stream each
    /// way until one end hangs up.
    fn establish(
        &self,
        ends: Ends,
        inbound: bool,
        reader: session::Reader,
        writer: session::Writer,
        data: impl Stream<Item = Result<FromClient, Status>> + Send + Unpin + 'static,
        asked: Asked,
    ) -> Response<CircuitStream> {
        let Ends { protocol, remote, local, user, port } = ends;
        let circuit_id = self.next_circuit.fetch_add(1, Ordering::Relaxed);
        let established = FromEngine {
            message: Some(packet_api::from_engine::Message::Established(Established {
                circuit_id,
                protocol: wire_protocol(protocol) as i32,
                port: port.map(|id| wire_port(&self.switch, id)),
                remote: Some(wire_address(remote)),
                // What they called, which is what the daemon resolves
                // the service from.
                local: Some(wire_address(local)),
                user: user.map(packet_api::Station::from),
                authenticated: false,
                local_echo: false,
            })),
        };
        let live = Live { ends, opened_unix_ms: crate::now_unix_ms(), inbound };
        let what = if inbound { "call accepted" } else { "call placed" };
        info!(circuit = circuit_id, ?protocol, ?remote, ?local, ?user, "{what}");
        pump_into_link(data, writer.cut_to(asked.paclen));
        let circuit = Circuit::open(Arc::clone(&self.inner), circuit_id, live);
        Response::new(circuit_stream(established, reader, circuit, asked.outstanding))
    }

    /// A ROSE virtual call to an X.121 address for an operator, through
    /// the ROSE thread.
    async fn connect_rose(
        &self,
        rose: packet_api::RoseEndpoint,
        requests: Streaming<Outbound>,
    ) -> Result<Response<CircuitStream>, Status> {
        let Some(thread) = &self.rose else {
            return Ok(refused(FailureReason::NotSupported, "this node does no ROSE"));
        };
        let dst = x121_of(
            rose.dst.as_ref().ok_or_else(|| Status::invalid_argument("no address called"))?,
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
            Err(rose::NoRose) => return Ok(refused(FailureReason::Unspecified, "ROSE is gone")),
        };
        self.placed(
            Placed {
                ends: Ends {
                    protocol: Kind::Rose,
                    remote: Address::X121(dst),
                    local: Address::Station(user),
                    user: Some(user),
                    port: None,
                },
                session,
                asked: Asked::default(),
            },
            requests,
        )
        .await
    }
}

/// A call this station placed, whatever it went out over.
///
/// The outbound twin of [`listener::Taken`]: each protocol parses its
/// own wire endpoint and places the call its own way, then says who
/// it is between in one shape, so what the client is told is written
/// once rather than three times.
struct Placed {
    ends: Ends,
    /// This end of it, before it has come up.
    session: session::Session,
    asked: Asked,
}

/// What a call of this protocol is called, for the one message that
/// has to name it.
fn what_ended(protocol: Kind) -> &'static str {
    match protocol {
        Kind::Ax25 => "link",
        Kind::Rose => "call",
        Kind::Netrom | Kind::Inp3 => "circuit",
    }
}

/// A port name off the wire, as the switch knows it.
fn port_named(switch: &switch::Handle, name: &str) -> Result<port::Id, Status> {
    switch.port_named(name).ok_or_else(|| {
        let names: Vec<String> =
            switch.port_list().into_iter().map(|p| p.name.to_string()).collect();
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

/// Wait for the answer to a call this station placed.  `Err` is what
/// the client is told when the call did not come up.
async fn came_up(
    protocol: Kind,
    reader: &mut session::Reader,
    writer: &session::Writer,
    requests: &mut Streaming<Outbound>,
) -> Result<(), Result<Response<CircuitStream>, Status>> {
    // Whoever placed it has already sent what opens it; wait for
    // the answer.
    match answer_unless_given_up(reader, writer, requests).await {
        Ok(Some(Received::Connected)) => Ok(()),
        Ok(Some(Received::Closed(why))) => {
            let (reason, detail) = failure_of(why);
            Err(Ok(refused(reason, detail)))
        }
        // It went away before answering.  FailureReason has no
        // word for that -- see ukza-7fy -- and guessing between
        // "refused" and "timed out" would tell the operator
        // something we do not know.
        Ok(Some(Received::Data { .. } | Received::Reset(_) | Received::Lost(_)) | None) => {
            Err(Ok(refused(
                FailureReason::Unspecified,
                format!("the {} ended before it came up", what_ended(protocol)),
            )))
        }
        Err(given_up) => Err(Err(given_up)),
    }
}

async fn answer_unless_given_up(
    reader: &mut session::Reader,
    writer: &session::Writer,
    requests: &mut Streaming<Outbound>,
) -> Result<Option<Received>, Status> {
    tokio::select! {
        answer = reader.recv() => Ok(answer),
        over = requests.next() => {
            let writer = writer.clone();
            let _ = tokio::task::spawn_blocking(move || writer.disconnect()).await;
            Err(urf::listen::given_up(over))
        }
    }
}

fn answered(call: listener::Incoming) -> (Ends, session::Session) {
    // Every call came over a link, so every one of them names the
    // port it arrived on; the client is told which.
    let port = Some(call.arrived_on());
    let listener::Taken { protocol, remote, local, user, session } = call.taken();
    let ends = Ends { protocol, remote, local, user, port };
    (ends, session)
}

// The link is already up -- a call is offered only once it is
// -- so consume the Connected it sent us and report the
// addresses the client needs.
async fn already_up(reader: &mut session::Reader) -> Result<(), Status> {
    match reader.recv().await {
        Some(Received::Connected) => Ok(()),
        Some(other) => {
            warn!(?other, "accepted a call that was already over");
            Err(Status::unavailable("the caller is already gone"))
        }
        None => Err(Status::unavailable("the caller is already gone")),
    }
}

/// The data messages of an accept stream, and the client's Disconnect
/// as `Done`.  The stream itself ends only when the client ends it.
fn inbound_data(
    requests: Streaming<Inbound>,
) -> impl Stream<Item = Result<FromClient, Status>> + Send + Unpin {
    Box::pin(requests.filter_map(|item| match item {
        Ok(Inbound { message: Some(packet_api::inbound::Message::Data(data)) }) => {
            Some(Ok(FromClient::Data(Bytes::from(data))))
        }
        Ok(Inbound { message: Some(packet_api::inbound::Message::Disconnect(_)) }) => {
            Some(Ok(FromClient::Done))
        }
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
        Ok(Outbound { message: Some(packet_api::outbound::Message::Data(data)) }) => {
            Some(Ok(FromClient::Data(Bytes::from(data))))
        }
        Ok(Outbound { message: Some(packet_api::outbound::Message::Disconnect(_)) }) => {
            Some(Ok(FromClient::Done))
        }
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
pub(crate) fn server(service: Service) -> tonic::transport::server::Router {
    let v1 = crate::v1::Service::new(service.objects.clone(), service.offered());
    tonic::transport::Server::builder()
        .initial_stream_window_size(WINDOW)
        .add_service(packet_api::packet_server::PacketServer::new(service))
        .add_service(packet_api::v1::packet_server::PacketServer::new(v1.clone()))
        .add_service(packet_api::v1::station_server::StationServer::new(v1))
}

/// Serve the session interface on `addr` until the runtime stops,
/// answering with the address it bound.
///
/// Binds before returning, so that an address the engine cannot
/// listen on is the caller's to refuse to run with, and so that a
/// caller who asked for port 0 learns the one the kernel gave.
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
        info!(at = %serving, "serving sessions");
        if let Err(e) = urf::listen::serve(incoming, server).await {
            warn!(error = %e, "session server stopped");
        }
    });
    debug!("session server spawned");
    Ok(at)
}

#[cfg(test)]
mod tests;
