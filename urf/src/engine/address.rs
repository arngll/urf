// SPDX-License-Identifier: ISC

//! The session interface's addresses, in urf's terms.
//!
//! Design: [session-interface](/docs/sessiond/design/session-interface.md)
//!
//! The interface addresses a station as a callsign string and an
//! SSID integer, which is the widest thing a proto3 message can say.
//! urf addresses one as a [`station::Id`], which is proof that the
//! callsign is a callsign and the SSID is in range.  Every conversion
//! between the two lives here, so the rest of the client works in
//! parsed types and the rest of urf never sees a wire message.
//!
//! The conversions into urf's types are fallible because the engine
//! can say things urf cannot name: an SSID above fifteen, an X.121
//! number where a session vocabulary has only callsigns.

use std::collections::BTreeMap;

use packet_api::{
    Address, Ax25Endpoint, CircuitStatus, Destination, Endpoint, Established, Failed,
    FailureReason, HamAddress, ListenerStatus, MonitoredFrame, Neighbor, NetromEndpoint,
    PortsReply, Protocol, RoseEndpoint, RoutesReply, Station, StatusReply, X121, address, endpoint,
    message,
};
use thiserror::Error;

use crate::events::Direction;
use crate::monitor::MonitorFrame;
use crate::transport::Info;
use crate::transport::{self, CircuitId, Datagram, EngineError};
use crate::types::netrom::{self, routing};
use crate::types::{arngll, port, rose, station};

/// Why something the engine said cannot be named in urf's terms.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Error {
    /// A field the interface requires the engine to set was not set.
    #[error("the engine named no {0}")]
    Absent(&'static str),
    #[error(transparent)]
    Station(#[from] station::WireError),
    /// A PID that is not a byte.
    #[error("PID {0} is not a byte")]
    Pid(u32),
    #[error("the engine named direction {0}, which is neither inbound nor outbound")]
    Direction(i32),
    #[error("the engine named reset reason {0}, which is not one")]
    ResetReason(i32),
    #[error("the engine named close reason {0}, which is not one")]
    CloseReason(i32),
    #[error("the engine named loss reason {0}, which is not one")]
    LossReason(i32),
    /// The engine did not say which protocol the circuit is on.
    #[error("the engine did not say which protocol the circuit is on")]
    NoProtocol,
    #[error("\"{alias}\" is not an alias: {source}")]
    NotAnAlias { alias: String, source: netrom::alias::Error },
    #[error("quality {0} is out of range (1-255)")]
    Quality(u32),
    #[error("obsolescence count {0} is out of range (0-255)")]
    Obsolescence(u32),
    #[error("hop count {0} is out of range (0-255)")]
    Hops(u32),
    #[error("\"{name}\" is not a port name: {source}")]
    NotAPort { name: String, source: port::NameError },
    #[error("\"{address}\" is not an X.121 address: {source}")]
    NotAnX121 { address: String, source: rose::Error },
    #[error("\"{address}\" is not a HAM-64 address: {source}")]
    NotAHam { address: String, source: arngll::Error },
    #[error("\"{0}\" is not a socket address")]
    NotASocket(String),
    #[error("the engine named a time urf cannot represent: {0}")]
    Time(i64),
}

impl TryFrom<&Address> for transport::Address {
    type Error = Error;

    fn try_from(addr: &Address) -> Result<Self, Error> {
        match addr.address.as_ref() {
            Some(address::Address::Station(station)) => Ok(Self::Station(station.try_into()?)),
            Some(address::Address::X121(x121)) => rose::Address::parse(&x121.address)
                .map(Self::X121)
                .map_err(|source| Error::NotAnX121 { address: x121.address.clone(), source }),
            Some(address::Address::Socket(socket)) => socket
                .address
                .parse()
                .map(Self::Socket)
                .map_err(|_| Error::NotASocket(socket.address.clone())),
            None => Err(Error::Absent("address")),
        }
    }
}

impl TryFrom<Protocol> for transport::Protocol {
    type Error = Error;

    fn try_from(protocol: Protocol) -> Result<Self, Error> {
        match protocol {
            Protocol::Ax25 => Ok(Self::Ax25),
            Protocol::Netrom => Ok(Self::Netrom),
            Protocol::Inp3 => Ok(Self::Inp3),
            Protocol::Rose => Ok(Self::Rose),
            Protocol::Telnet => Ok(Self::Telnet),
            Protocol::Ssh => Ok(Self::Ssh),
            Protocol::Sftp => Ok(Self::Sftp),
            Protocol::Unspecified => Err(Error::NoProtocol),
        }
    }
}

fn protocol(wire: i32) -> Result<transport::Protocol, Error> {
    Protocol::try_from(wire).map_err(|_| Error::NoProtocol)?.try_into()
}

impl TryFrom<&ListenerStatus> for transport::ListenerStatus {
    type Error = Error;

    fn try_from(listener: &ListenerStatus) -> Result<Self, Error> {
        Ok(Self {
            protocol: protocol(listener.protocol)?,
            address: listener.address.as_ref().map(TryInto::try_into).transpose()?,
            ports: listener.ports.iter().map(|name| port_named(name)).collect::<Result<_, _>>()?,
            backlog: listener.backlog,
            pending: listener.pending,
        })
    }
}

impl TryFrom<&CircuitStatus> for transport::CircuitStatus {
    type Error = Error;

    fn try_from(circuit: &CircuitStatus) -> Result<Self, Error> {
        Ok(Self {
            circuit: CircuitId(circuit.circuit_id),
            protocol: protocol(circuit.protocol)?,
            remote: required(circuit.remote.as_ref(), "remote")?,
            local: required(circuit.local.as_ref(), "local")?,
            user: circuit.user.as_ref().map(station::Id::try_from).transpose()?,
            port: circuit.port.as_deref().map(port_named).transpose()?,
            opened: at_unix_ms(circuit.opened_unix_ms)?,
            inbound: circuit.inbound,
        })
    }
}

fn required<'a, W, T>(field: Option<&'a W>, what: &'static str) -> Result<T, Error>
where
    T: TryFrom<&'a W>,
    Error: From<T::Error>,
{
    Ok(T::try_from(field.ok_or(Error::Absent(what))?)?)
}

fn at_unix_ms(ms: i64) -> Result<jiff::Timestamp, Error> {
    jiff::Timestamp::from_millisecond(ms).map_err(|_| Error::Time(ms))
}

fn ham(address: Option<&HamAddress>, what: &'static str) -> Result<arngll::Address, Error> {
    let address = &address.ok_or(Error::Absent(what))?.address;
    arngll::Address::parse(address)
        .map_err(|source| Error::NotAHam { address: address.clone(), source })
}

impl TryFrom<&packet_api::Message> for Datagram {
    type Error = Error;

    fn try_from(received: &packet_api::Message) -> Result<Self, Error> {
        let port = port_named(&received.port)?;
        let at = at_unix_ms(received.at_unix_ms)?;
        let payload = bytes::Bytes::from(received.payload.clone());
        match received.addressing.as_ref() {
            Some(message::Addressing::Ax25(ax25)) => ui(ax25, port, payload, at),
            Some(message::Addressing::Arngll(arngll)) => Ok(Self::Arngll {
                port,
                src: ham(arngll.src.as_ref(), "source")?,
                dst: ham(arngll.dst.as_ref(), "destination")?,
                relay: relay(arngll)?,
                payload,
                at,
            }),
            None => Err(Error::Absent("addressing")),
        }
    }
}

fn ui(
    ax25: &packet_api::Ax25Datagram,
    port: port::Name,
    payload: bytes::Bytes,
    at: jiff::Timestamp,
) -> Result<Datagram, Error> {
    let pid = ax25.pid.ok_or(Error::Absent("PID"))?;
    Ok(Datagram::Ui {
        port,
        src: required(ax25.src.as_ref(), "source")?,
        dst: required(ax25.dst.as_ref(), "destination")?,
        via: ax25.via.iter().map(station::Id::try_from).collect::<Result<_, _>>()?,
        pid: u8::try_from(pid).map_err(|_| Error::Pid(pid))?,
        payload,
        at,
    })
}

fn relay(
    arngll: &packet_api::ArngllDatagram,
) -> Result<Option<(arngll::Address, arngll::Direction)>, Error> {
    let Some(relay) = arngll.relay.as_ref() else { return Ok(None) };
    let direction = match packet_api::Direction::try_from(arngll.direction) {
        Ok(packet_api::Direction::Inbound) => arngll::Direction::Inbound,
        Ok(packet_api::Direction::Outbound) => arngll::Direction::Outbound,
        Ok(packet_api::Direction::Unspecified) => return Err(Error::Absent("direction")),
        Err(_) => return Err(Error::Direction(arngll.direction)),
    };
    Ok(Some((ham(Some(relay), "relay")?, direction)))
}

impl TryFrom<&packet_api::Reset> for crate::circuit::Reset {
    type Error = Error;

    fn try_from(reset: &packet_api::Reset) -> Result<Self, Error> {
        let reason = match packet_api::ResetReason::try_from(reset.reason) {
            Ok(packet_api::ResetReason::Remote) => crate::circuit::ResetReason::Remote,
            Ok(packet_api::ResetReason::Unspecified) => return Err(Error::Absent("reset reason")),
            Err(_) => return Err(Error::ResetReason(reset.reason)),
        };
        Ok(Self { reason, detail: reset.detail.clone() })
    }
}

impl TryFrom<&packet_api::Loss> for crate::circuit::Loss {
    type Error = Error;

    fn try_from(loss: &packet_api::Loss) -> Result<Self, Error> {
        use crate::circuit::LossReason;
        let reason = match packet_api::LossReason::try_from(loss.reason) {
            Ok(packet_api::LossReason::Decompression) => LossReason::Decompression,
            Ok(packet_api::LossReason::BoundExceeded) => LossReason::BoundExceeded,
            Ok(packet_api::LossReason::Interleaved) => LossReason::Interleaved,
            Ok(packet_api::LossReason::Reassembly) => LossReason::Reassembly,
            Ok(packet_api::LossReason::Unspecified) => return Err(Error::Absent("loss reason")),
            Err(_) => return Err(Error::LossReason(loss.reason)),
        };
        Ok(Self { reason, detail: loss.detail.clone() })
    }
}

impl TryFrom<&packet_api::Close> for crate::circuit::Close {
    type Error = Error;

    fn try_from(close: &packet_api::Close) -> Result<Self, Error> {
        use crate::circuit::Reason;
        let reason = match packet_api::CloseReason::try_from(close.reason) {
            Ok(packet_api::CloseReason::Normal) => Reason::Normal,
            Ok(packet_api::CloseReason::RemoteBusy) => Reason::RemoteBusy,
            Ok(packet_api::CloseReason::Timeout) => Reason::Timeout,
            Ok(packet_api::CloseReason::LinkFailure) => Reason::LinkFailure,
            Ok(packet_api::CloseReason::EngineShutdown) => Reason::EngineShutdown,
            Ok(packet_api::CloseReason::Unspecified) => return Err(Error::Absent("close reason")),
            Err(_) => return Err(Error::CloseReason(close.reason)),
        };
        Ok(Self { reason, detail: close.detail.clone() })
    }
}

impl From<crate::circuit::Reset> for packet_api::Reset {
    fn from(reset: crate::circuit::Reset) -> Self {
        let reason = match reset.reason {
            crate::circuit::ResetReason::Remote => packet_api::ResetReason::Remote,
        };
        Self { reason: reason as i32, detail: reset.detail }
    }
}

impl From<crate::circuit::Loss> for packet_api::Loss {
    fn from(loss: crate::circuit::Loss) -> Self {
        use crate::circuit::LossReason;
        let reason = match loss.reason {
            LossReason::Decompression => packet_api::LossReason::Decompression,
            LossReason::BoundExceeded => packet_api::LossReason::BoundExceeded,
            LossReason::Interleaved => packet_api::LossReason::Interleaved,
            LossReason::Reassembly => packet_api::LossReason::Reassembly,
        };
        Self { reason: reason as i32, detail: loss.detail }
    }
}

impl From<crate::circuit::Close> for packet_api::Close {
    fn from(close: crate::circuit::Close) -> Self {
        use crate::circuit::Reason;
        let reason = match close.reason {
            Reason::Normal => packet_api::CloseReason::Normal,
            Reason::RemoteBusy => packet_api::CloseReason::RemoteBusy,
            Reason::Timeout => packet_api::CloseReason::Timeout,
            Reason::LinkFailure => packet_api::CloseReason::LinkFailure,
            Reason::EngineShutdown => packet_api::CloseReason::EngineShutdown,
            Reason::EngineFailure => packet_api::CloseReason::Unspecified,
        };
        Self { reason: reason as i32, detail: close.detail }
    }
}

impl TryFrom<&MonitoredFrame> for MonitorFrame {
    type Error = Error;

    fn try_from(frame: &MonitoredFrame) -> Result<Self, Error> {
        Ok(Self {
            port: port_named(&frame.port)?,
            direction: if frame.transmitted { Direction::Tx } else { Direction::Rx },
            raw: bytes::Bytes::from(frame.frame.clone()),
            timestamp: at_unix_ms(frame.at_unix_ms)?,
        })
    }
}

/// The engine's status, as urf reads it.
///
/// An entry urf cannot name is dropped with a warning, as in
/// [`tables`].
pub(crate) fn status(reply: &StatusReply) -> transport::Status {
    transport::Status { listeners: kept(&reply.listeners), circuits: kept(&reply.circuits) }
}

fn kept<'a, W, T: TryFrom<&'a W, Error = Error>>(wire: &'a [W]) -> Vec<T> {
    wire.iter()
        .filter_map(|entry| match T::try_from(entry) {
            Ok(parsed) => Some(parsed),
            Err(e) => {
                log::warn!("the engine reported something urf cannot name: {e}");
                None
            }
        })
        .collect()
}

fn quality(q: u32) -> Result<routing::Quality, Error> {
    u8::try_from(q).ok().and_then(routing::Quality::new).ok_or(Error::Quality(q))
}

impl TryFrom<&Destination> for routing::Destination {
    type Error = Error;

    fn try_from(dest: &Destination) -> Result<Self, Error> {
        let alias = match dest.alias.as_ref().map(|a| a.alias.as_str()).filter(|a| !a.is_empty()) {
            Some(text) => Some(
                netrom::Alias::parse(text)
                    .map_err(|source| Error::NotAnAlias { alias: text.to_owned(), source })?,
            ),
            None => None,
        };
        let word = match (dest.hops, dest.rtt_ms) {
            (None, None) => routing::Word::Netrom {
                obsolescence: u8::try_from(dest.obsolescence)
                    .map_err(|_| Error::Obsolescence(dest.obsolescence))?,
            },
            (Some(hops), Some(ms)) => routing::Word::Inp3 {
                hops: u8::try_from(hops).map_err(|_| Error::Hops(hops))?,
                rtt: std::time::Duration::from_millis(u64::from(ms)),
            },
            (Some(_), None) => return Err(Error::Absent("round trip time")),
            (None, Some(_)) => return Err(Error::Absent("hops")),
        };
        Ok(Self {
            station: required(dest.station.as_ref(), "destination")?,
            alias,
            neighbor: required(dest.neighbor.as_ref(), "neighbor")?,
            quality: quality(dest.quality)?,
            word,
            port: port_named(&dest.port)?,
        })
    }
}

impl TryFrom<&Neighbor> for routing::Neighbor {
    type Error = Error;

    fn try_from(neighbor: &Neighbor) -> Result<Self, Error> {
        Ok(Self {
            station: required(neighbor.station.as_ref(), "neighbor")?,
            port: port_named(&neighbor.port)?,
            quality: quality(neighbor.quality)?,
            locked: neighbor.locked,
        })
    }
}

/// The engine's routing tables, as urf reads them.
///
/// An entry urf cannot name is dropped with a warning rather than
/// failing the whole reply, as a port is in [`offered`].
pub(crate) fn tables(reply: &RoutesReply) -> routing::Tables {
    routing::Tables { destinations: kept(&reply.destinations), neighbors: kept(&reply.neighbors) }
}

impl From<&transport::Endpoint> for Endpoint {
    fn from(endpoint: &transport::Endpoint) -> Self {
        let endpoint = match endpoint {
            transport::Endpoint::Ax25 { port, dst, via, src } => {
                endpoint::Endpoint::Ax25(Ax25Endpoint {
                    dst: Some(dst.into()),
                    src: Some(src.into()),
                    via: via.iter().map(Station::from).collect(),
                    port: port.as_ref().map(ToString::to_string),
                    paclen: None,
                    report_outstanding: false,
                })
            }
            transport::Endpoint::Netrom { dst, user } => {
                endpoint::Endpoint::Netrom(NetromEndpoint {
                    dst: Some(dst.into()),
                    user: Some(user.into()),
                })
            }
            transport::Endpoint::Rose { dst, user, called } => {
                endpoint::Endpoint::Rose(RoseEndpoint {
                    dst: Some(X121 { address: dst.digits() }),
                    user: Some(user.into()),
                    called: called.as_ref().map(Station::from),
                })
            }
        };
        Self { endpoint: Some(endpoint) }
    }
}

impl From<&Failed> for EngineError {
    fn from(failed: &Failed) -> Self {
        let reason = match FailureReason::try_from(failed.reason) {
            Ok(FailureReason::NoRoute) => "no route",
            Ok(FailureReason::Refused) => "refused",
            Ok(FailureReason::Timeout) => "timed out",
            Ok(FailureReason::Busy) => "busy",
            Ok(FailureReason::NoSuchPort) => "no such port",
            Ok(FailureReason::NotSupported) => "the engine does not speak that protocol",
            Ok(FailureReason::NoSuchListener) => "the listener is gone",
            Ok(FailureReason::AlreadyLinked) => "already linked to that station",
            Ok(FailureReason::EngineFull) => "the engine has no room for another link",
            // An engine that names no reason, or one this build does
            // not know, still refused the call.
            Ok(FailureReason::Unspecified) | Err(_) => "refused without a reason",
        };
        Self::Failed(if failed.detail.is_empty() {
            reason.to_owned()
        } else {
            format!("{reason}: {}", failed.detail)
        })
    }
}

pub(super) fn spoken(established: &Established) -> Result<transport::Protocol, Error> {
    let protocol = Protocol::try_from(established.protocol).map_err(|_| Error::NoProtocol)?;
    transport::Protocol::try_from(protocol)
}

pub(super) fn settled_on(established: &Established) -> Result<Option<port::Name>, Error> {
    established.port.as_deref().map(port_named).transpose()
}

fn port_named(name: &str) -> Result<port::Name, Error> {
    port::Name::parse(name).map_err(|source| Error::NotAPort { name: name.to_owned(), source })
}

impl TryFrom<&Established> for Info {
    type Error = Error;

    fn try_from(established: &Established) -> Result<Self, Error> {
        let protocol = spoken(established)?;
        Ok(Self {
            remote: required(established.remote.as_ref(), "caller")?,
            local: required(established.local.as_ref(), "address dialled")?,
            user: established.user.as_ref().map(station::Id::try_from).transpose()?,
            authenticated: established.authenticated,
            local_echo: established.local_echo,
            protocol,
            port: settled_on(established)?,
            circuit: CircuitId(established.circuit_id),
            service: None,
        })
    }
}

/// The ports the engine offers, as urf numbers them.
///
/// A port past the last urf can number is dropped with a warning
/// rather than failing the whole reply: the operator can still use
/// the ports urf can name.
pub(crate) fn offered(reply: &PortsReply) -> BTreeMap<port::Num, transport::Port> {
    reply
        .ports
        .iter()
        .enumerate()
        .filter_map(|(at, p)| {
            let Some(num) = u16::try_from(at + 1).ok().and_then(port::Num::new) else {
                log::warn!("{:?} is past the last port urf can number", p.name);
                return None;
            };
            let name = port_named(&p.name).map_err(|e| log::warn!("{e}")).ok()?;
            let station = match p.station.as_ref().map(station::Id::try_from) {
                Some(Ok(id)) => Some(id),
                Some(Err(e)) => {
                    log::warn!("port {:?}: {e}", p.name);
                    None
                }
                None => None,
            };
            Some((
                num,
                transport::Port {
                    name,
                    num,
                    station,
                    modem: p.modem.clone(),
                    channel: p.channel.clone(),
                },
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests;
