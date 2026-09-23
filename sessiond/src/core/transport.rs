// SPDX-License-Identifier: MIT

//! Control-plane seam to the protocol engine.
//!
//! Design: [extraction](/docs/design/extraction.md)
//!
//! The session server never touches a frame.  Everything below the
//! session layer — AX.25 links, NET/ROM circuits, digipeating,
//! timers — lives in the protocol engine (ukza) on the far side of
//! this seam.  [`Connector`] is the control plane: opening outbound
//! connections and sending unnumbered data.  Per-connection byte
//! flow uses [`crate::protocol::transport::Circuit`].
//!
//! [`Unattached`] is the stand-in until the gRPC client to ukza
//! exists: every operation fails with [`EngineError::NoBackend`]
//! and no ports are offered.  Services that render protocol state
//! show it as absent — never as fabricated zeros.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::Arc;

use crate::core::session;
use crate::protocol::transport::{self, Circuit, Reader, Received};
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
        port: Option<String>,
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
    pub port: Option<String>,
    pub circuit: Circuit,
}

pub const DATAGRAM_BROADCAST_CAPACITY: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Datagram {
    Ui {
        port: String,
        src: station::Id,
        dst: station::Id,
        via: Vec<station::Id>,
        pid: u8,
        payload: Bytes,
        at: jiff::Timestamp,
    },
    Arngll {
        port: String,
        src: arngll::Address,
        dst: arngll::Address,
        relay: Option<(arngll::Address, arngll::Direction)>,
        payload: Bytes,
        at: jiff::Timestamp,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sent {
    pub acknowledged: bool,
    pub tries: NonZeroU32,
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
    pub(crate) fn word(self) -> &'static str {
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
    pub ports: Vec<String>,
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
    pub port: Option<String>,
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
/// The gRPC client to ukza implements this.  Test doubles implement
/// it over in-memory channels (see
/// [`crate::protocol::transport::pair`]).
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
        port: &str,
        src: station::Id,
        dst: station::Id,
        path: &[station::Id],
        payload: Bytes,
    ) -> Result<(), EngineError>;

    async fn send_arngll(
        &self,
        port: &str,
        src: arngll::Address,
        dst: arngll::Address,
        relay: Option<arngll::Address>,
        ack: Option<bool>,
        payload: Bytes,
    ) -> Result<Sent, EngineError>;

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
    fn listen(&self, router: Arc<dyn session::Router>);
}

/// A port the engine offers: the operator's name for it, the number
/// usrv gave it, the callsign it answers on, and the modem and
/// channel it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub name: String,
    pub num: port::Num,
    pub station: Option<station::Id>,
    pub modem: String,
    pub channel: String,
}

pub(crate) fn numbered(ports: &BTreeMap<port::Num, Port>, name: &str) -> Option<port::Num> {
    ports.values().find(|port| port.name == name).map(|port| port.num)
}

pub(crate) fn named(ports: &BTreeMap<port::Num, Port>, num: port::Num) -> Option<&str> {
    ports.get(&num).map(|port| port.name.as_str())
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
        _port: &str,
        _src: station::Id,
        dst: station::Id,
        _path: &[station::Id],
        _payload: Bytes,
    ) -> Result<(), EngineError> {
        log::debug!("UI frame to {dst} dropped: no protocol backend attached");
        Err(EngineError::NoBackend)
    }

    async fn send_arngll(
        &self,
        _port: &str,
        _src: arngll::Address,
        dst: arngll::Address,
        _relay: Option<arngll::Address>,
        _ack: Option<bool>,
        _payload: Bytes,
    ) -> Result<Sent, EngineError> {
        log::debug!("ARNGLL datagram to {dst} dropped: no protocol backend attached");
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

    fn listen(&self, _router: Arc<dyn session::Router>) {
        // No engine, so no session ever arrives.
    }
}

/// Bridge a circuit's inbound data into a
/// [`SessionEvent`](crate::core::sessions::SessionEvent) channel.
///
/// Emits `Connected` once, then `Data` per chunk and `Reset` when the
/// link beneath starts over, then `Disconnected` when the
/// conversation ends.  A transitional shim for the two consumers
/// still structured around event polling, RHP (usrv-6so.28) and
/// the TNC emulator (usrv-6so.4); it goes with them.
pub(crate) fn spawn_event_shim(
    mut reader: Box<dyn Reader>,
) -> tokio::sync::mpsc::Receiver<crate::core::sessions::SessionEvent> {
    use crate::core::sessions::SessionEvent;
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        let _ = event_tx.send(SessionEvent::Connected).await;
        loop {
            match reader.recv().await {
                Ok(Received::Data(data)) => {
                    if event_tx.send(SessionEvent::Data(data)).await.is_err() {
                        break;
                    }
                }
                Ok(Received::Reset(reset)) => {
                    if event_tx.send(SessionEvent::Reset(reset)).await.is_err() {
                        break;
                    }
                }
                Ok(Received::Closed(close)) => {
                    let _ = event_tx.send(SessionEvent::Disconnected(close)).await;
                    break;
                }
                Err(transport::Error::Disconnected) => break,
            }
        }
    });
    event_rx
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
        let err = c.send_ui("vhf0", src, dst, &[], Bytes::from_static(b"hi")).await.unwrap_err();
        assert_eq!(err, EngineError::NoBackend);
    }

    #[tokio::test]
    async fn unattached_send_arngll_fails_with_no_backend() {
        let src = arngll::Address::parse("N0CALL").unwrap();
        let dst = arngll::Address::parse("VK2DOT").unwrap();
        let err = Unattached
            .send_arngll("vhf0", src, dst, None, None, Bytes::from_static(b"hi"))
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
                port: Some("udp0".to_owned()),
                dst: id("VK2DOT"),
                via: Vec::new(),
                src: id("N7LEM")
            }
            .to_string(),
            "VK2DOT on port udp0"
        );
        assert_eq!(
            Endpoint::Ax25 {
                port: Some("udp0".to_owned()),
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
