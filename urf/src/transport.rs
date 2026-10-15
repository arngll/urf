// SPDX-License-Identifier: ISC

//! Control-plane seam to the protocol engine.
//!
//! Design: [extraction](/docs/sessiond/design/extraction.md)
//!
//! The session server never touches a frame.  Everything below the
//! session layer — AX.25 links, NET/ROM circuits, digipeating,
//! timers — lives in the protocol engine (packetd) on the far side of
//! this seam.  [`Connector`] is the control plane: opening outbound
//! connections and sending unnumbered data.  Per-connection byte
//! flow uses [`crate::circuit::Circuit`].
//!
//! [`Unattached`] is the connector when the operator names no engine:
//! every operation fails with [`EngineError::NoBackend`] and no ports
//! are offered.  Services that render protocol state show it as
//! absent — never as fabricated zeros.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::circuit::Circuit;
use crate::config;
use crate::types::{arngll, netrom, port, rose, station};
use bytes::Bytes;

/// Why the engine did not answer: there is none attached, or it
/// refused or could not reach what was asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    /// No protocol backend is attached.
    #[error("no protocol backend attached")]
    NoBackend,
    /// The backend refused the request or could not reach the remote.
    #[error("{0}")]
    Failed(String),
}

/// An outbound call: where it goes, and over which protocol.
///
/// Each protocol needs different things and names the caller
/// differently, so each says so itself rather than sharing one
/// argument list where a `None` means "some other protocol".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// A connected-mode AX.25 link on one port, optionally
    /// digipeated.  `src` is the address the frames name as their
    /// source — the node's callsign, or a service's own.
    Ax25 {
        /// The engine channel to transmit on, by name; `None` leaves
        /// the choice to the engine, which is what a call to an
        /// address this station answers at needs: it is served over
        /// the loopback and no port transmits it.
        port: Option<port::Name>,
        /// The station being called.
        dst: station::Id,
        /// Digipeaters to route through, in order.
        via: Vec<station::Id>,
        /// The address the call is placed from.
        src: station::Id,
    },
    /// A NET/ROM circuit.  The engine routes it, by NET/ROM or
    /// INP3, so no port is named.  `user` is the operator the
    /// circuit is opened for, which NET/ROM delivers to the far end
    /// so the answering node knows who is calling.
    Netrom {
        /// The node being called.
        dst: station::Id,
        /// The operator the circuit is opened for.
        user: station::Id,
    },
    /// A ROSE virtual call, addressed by X.121 number.
    Rose {
        /// The number being called.
        dst: rose::Address,
        /// The operator the call is placed for.
        user: station::Id,
        called: Option<station::Id>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CircuitId(pub u64);

impl std::fmt::Display for CircuitId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

pub struct Established {
    pub id: CircuitId,
    pub protocol: Protocol,
    pub port: Option<port::Name>,
    pub circuit: Circuit,
}

pub const DATAGRAM_BROADCAST_CAPACITY: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Datagram {
    Ui {
        port: port::Name,
        src: station::Id,
        dst: station::Id,
        via: Vec<station::Id>,
        pid: u8,
        payload: Bytes,
        at: jiff::Timestamp,
    },
    Arngll {
        port: port::Name,
        src: arngll::Address,
        dst: arngll::Address,
        relay: Option<(arngll::Address, arngll::Direction)>,
        payload: Bytes,
        at: jiff::Timestamp,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
pub enum Protocol {
    #[strum(serialize = "AX.25")]
    Ax25,
    #[strum(serialize = "NET/ROM")]
    Netrom,
    #[strum(serialize = "INP3")]
    Inp3,
    #[strum(serialize = "ROSE")]
    Rose,
    Telnet,
    #[strum(serialize = "SSH")]
    Ssh,
    #[strum(serialize = "SFTP")]
    Sftp,
}

impl Protocol {
    pub fn word(self) -> &'static str {
        match self {
            Self::Ax25 => "AX25",
            Self::Netrom => "NETROM",
            Self::Inp3 => "INP3",
            Self::Rose => "ROSE",
            Self::Telnet => "TELNET",
            Self::Ssh => "SSH",
            Self::Sftp => "SFTP",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Address {
    Station(station::Id),
    X121(rose::Address),
    Socket(std::net::SocketAddr),
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Station(id) => write!(f, "{id}"),
            Self::X121(number) => write!(f, "{number}"),
            Self::Socket(address) => write!(f, "{address}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerStatus {
    pub protocol: Protocol,
    pub address: Option<Address>,
    pub ports: Vec<port::Name>,
    pub backlog: u32,
    pub pending: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CircuitStatus {
    pub circuit: CircuitId,
    pub protocol: Protocol,
    pub remote: Address,
    pub local: Address,
    pub user: Option<station::Id>,
    pub port: Option<port::Name>,
    pub opened: jiff::Timestamp,
    pub inbound: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub listeners: Vec<ListenerStatus>,
    pub circuits: Vec<CircuitStatus>,
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // A call to an address this station answers at names no
            // port: the engine serves it here.
            Self::Ax25 { port: None, dst, .. } => write!(f, "{dst}"),
            Self::Ax25 { port: Some(port), dst, via, .. } if via.is_empty() => {
                write!(f, "{dst} on port {port}")
            }
            Self::Ax25 { port: Some(port), dst, via, .. } => {
                let path: Vec<String> = via.iter().map(ToString::to_string).collect();
                write!(f, "{dst} on port {port} via {}", path.join(", "))
            }
            Self::Netrom { dst, .. } => write!(f, "{dst}"),
            Self::Rose { dst, called: Some(called), .. } => write!(f, "{called} at {dst}"),
            Self::Rose { dst, called: None, .. } => write!(f, "{dst}"),
        }
    }
}

/// Control-plane interface to the protocol engine.
///
/// The gRPC client to packetd implements this.  Test doubles implement
/// it over in-memory channels (see
/// [`crate::circuit::pair`]).
#[async_trait::async_trait]
pub trait Connector: Send + Sync {
    /// Place an outbound call.
    ///
    /// Resolves once the connection is established — backpressure
    /// and retries live inside the engine.
    async fn connect(&self, endpoint: Endpoint) -> Result<Established, EngineError>;

    /// Send an unnumbered (UI) text frame — beacons, CQ, APRS RF.
    ///
    /// `src` is the transmitting identity (APRS beacons may use a
    /// distinct SSID).  The payload is text (PID 0xF0); protocol
    /// broadcasts like NODES originate inside the engine.
    async fn send_ui(
        &self,
        port: &port::Name,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: Bytes,
    ) -> Result<(), EngineError>;

    /// The ports the engine offers, by number (none when unattached).
    fn ports(&self) -> BTreeMap<port::Num, Port>;

    async fn routes(&self) -> Result<netrom::routing::Tables, EngineError>;

    async fn status(&self) -> Result<Status, EngineError>;

    /// Hand incoming sessions to `router` for as long as the engine
    /// runs.
    ///
    /// The engine pushes a session as it is accepted; the router
    /// decides which service answers it.  Called once at startup,
    /// before any session can arrive.
    fn listen(&self, router: Arc<dyn Router>);
}

/// A port the engine offers: the operator's name for it, the number
/// urf gave it, the callsign it answers on, and the modem and
/// channel it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub name: port::Name,
    pub num: port::Num,
    pub station: Option<station::Id>,
    pub modem: String,
    pub channel: String,
}

pub fn numbered(ports: &BTreeMap<port::Num, Port>, name: &port::Name) -> Option<port::Num> {
    ports.values().find(|port| &port.name == name).map(|port| port.num)
}

pub fn sending_ports(
    offered: &BTreeMap<port::Num, Port>,
    wanted: &[port::Name],
) -> Vec<port::Name> {
    if wanted.is_empty() {
        return offered.values().map(|port| port.name.clone()).collect();
    }
    wanted.iter().filter(|name| numbered(offered, name).is_some()).cloned().collect()
}

pub fn named(ports: &BTreeMap<port::Num, Port>, num: port::Num) -> Option<&port::Name> {
    ports.get(&num).map(|port| &port.name)
}

/// The engine offers no port by the number a caller named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no port {0}")]
pub struct NoSuchPort(pub port::Num);

/// Where a call placed by port number goes: over NET/ROM when the
/// caller named no port, over AX.25 on the engine port of that number
/// otherwise.
pub fn endpoint_for(
    connector: &dyn Connector,
    port: Option<port::Num>,
    local: &station::Id,
    remote: &station::Id,
) -> Result<Endpoint, NoSuchPort> {
    let Some(num) = port else {
        return Ok(Endpoint::Netrom { dst: *remote, user: *local });
    };
    let name = named(&connector.ports(), num).ok_or(NoSuchPort(num))?.to_owned();
    Ok(Endpoint::Ax25 { port: Some(name), dst: *remote, via: Vec::new(), src: *local })
}

/// The null backend: no engine attached.
///
/// Every connect and transmit fails with
/// [`EngineError::NoBackend`]; no ports are offered.  Local
/// services (telnet, SSH, HTTP, BBS, mail exchange over TCP) are
/// fully functional without any backend.
pub struct Unattached;

#[async_trait::async_trait]
impl Connector for Unattached {
    async fn connect(&self, endpoint: Endpoint) -> Result<Established, EngineError> {
        log::debug!("call to {endpoint} refused: no protocol backend attached");
        Err(EngineError::NoBackend)
    }

    async fn send_ui(
        &self,
        _port: &port::Name,
        _src: station::Id,
        dst: station::Id,
        _path: &[station::Id],
        _payload: Bytes,
    ) -> Result<(), EngineError> {
        log::debug!("UI frame to {dst} dropped: no protocol backend attached");
        Err(EngineError::NoBackend)
    }

    fn ports(&self) -> BTreeMap<port::Num, Port> {
        BTreeMap::new()
    }

    async fn routes(&self) -> Result<netrom::routing::Tables, EngineError> {
        Err(EngineError::NoBackend)
    }

    async fn status(&self) -> Result<Status, EngineError> {
        Err(EngineError::NoBackend)
    }

    fn listen(&self, _router: Arc<dyn Router>) {
        // No engine, so no session ever arrives.
    }
}

/// An incoming session's addressing, passed to the [`Router`].
#[derive(Debug)]
pub struct Info {
    /// The remote station (who is calling).
    pub remote: Address,
    /// The local station ID the remote called (node call, BBS call,
    /// chat call, …).  The router selects the service by this.
    pub local: Address,
    pub user: Option<station::Id>,
    pub authenticated: bool,
    pub local_echo: bool,
    pub protocol: Protocol,
    /// The port the session arrived on, by name (`None` for circuits).
    pub port: Option<port::Name>,
    pub circuit: CircuitId,
    pub service: Option<config::services::Name>,
}

/// What the router did with an arrival.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answered {
    Session(crate::types::keys::SessionKey),
    Transfer,
    Refused,
}

/// Selects the service for an incoming session.
///
/// The protocol engine calls [`route`](Router::route) when a new
/// session is accepted, handing over the connected [`Circuit`].  The
/// implementation decides which handler runs the session, spawns it,
/// and owns the session for its lifetime.
#[async_trait::async_trait]
pub trait Router: Send + Sync + 'static {
    /// Route an incoming session to its service.
    ///
    /// Awaited on the engine's task.  Implementations must not block;
    /// spawn any long-running work as a separate task.
    async fn route(&self, info: Info, circuit: Circuit) -> Answered;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unattached_connect_fails_with_no_backend() {
        let c = Unattached;
        let user = station::Id::parse("N0CALL").unwrap();
        let dst = station::Id::parse("W1AW").unwrap();
        match c.connect(Endpoint::Netrom { dst, user }).await {
            Err(err) => assert_eq!(err, EngineError::NoBackend),
            Ok(_) => panic!("unattached connect should fail"),
        }
    }

    #[tokio::test]
    async fn unattached_send_ui_fails_with_no_backend() {
        let c = Unattached;
        let dst = station::Id::parse("BEACON").unwrap();
        let src = station::Id::parse("N0CALL").unwrap();
        let err = c
            .send_ui(
                &crate::types::port::Name::parse("vhf0").unwrap(),
                src,
                dst,
                &[],
                Bytes::from_static(b"hi"),
            )
            .await
            .unwrap_err();
        assert_eq!(err, EngineError::NoBackend);
    }

    #[test]
    fn unattached_offers_no_ports() {
        assert!(Unattached.ports().is_empty());
    }

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[test]
    fn a_call_reads_back_as_the_operator_dialled_it() {
        assert_eq!(
            Endpoint::Ax25 {
                port: Some(crate::types::port::Name::parse("udp0").unwrap()),
                dst: id("VK2DOT"),
                via: Vec::new(),
                src: id("N7LEM")
            }
            .to_string(),
            "VK2DOT on port udp0"
        );
        assert_eq!(
            Endpoint::Ax25 {
                port: Some(crate::types::port::Name::parse("udp0").unwrap()),
                dst: id("VK2DOT"),
                via: vec![id("N1CALL"), id("N2CALL")],
                src: id("N7LEM"),
            }
            .to_string(),
            "VK2DOT on port udp0 via N1CALL, N2CALL"
        );
        assert_eq!(Endpoint::Netrom { dst: id("VK2DOT"), user: id("N7LEM") }.to_string(), "VK2DOT");
        assert_eq!(
            Endpoint::Rose {
                dst: rose::Address::parse("2043651001").unwrap(),
                user: id("N7LEM"),
                called: None,
            }
            .to_string(),
            "2043651001"
        );
        assert_eq!(
            Endpoint::Rose {
                dst: rose::Address::parse("2043651001").unwrap(),
                user: id("N7LEM"),
                called: Some(id("VK2DOT-9")),
            }
            .to_string(),
            "VK2DOT-9 at 2043651001"
        );
    }
    #[test]
    fn a_protocol_is_shown_the_way_operators_write_it() {
        assert_eq!(Protocol::Ax25.to_string(), "AX.25");
        assert_eq!(Protocol::Netrom.to_string(), "NET/ROM");
        assert_eq!(Protocol::Telnet.to_string(), "Telnet");
        assert_eq!(Protocol::Netrom.word(), "NETROM");
    }
}
