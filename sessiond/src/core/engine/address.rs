// SPDX-License-Identifier: MIT

//! The session interface's addresses, in usrv's terms.
//!
//! Design: [session-interface](/docs/design/session-interface.md)
//!
//! The interface addresses a station as a callsign string and an
//! SSID integer, which is the widest thing a proto3 message can say.
//! usrv addresses one as a [`station::Id`], which is proof that the
//! callsign is a callsign and the SSID is in range.  Every conversion
//! between the two lives here, so the rest of the client works in
//! parsed types and the rest of usrv never sees a wire message.
//!
//! The conversions into usrv's types are fallible because the engine
//! can say things usrv cannot name: an SSID above fifteen, an X.121
//! number where a session vocabulary has only callsigns.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use thiserror::Error;
use usession::{
    Address, Ax25Endpoint, CircuitStatus, Destination, Endpoint, Established, Failed,
    FailureReason, HamAddress, ListenerStatus, MonitoredFrame, Neighbor, NetromEndpoint,
    PortsReply, Protocol, RoseEndpoint, RoutesReply, SendMsgReply, Station, StatusReply, X121,
    address, endpoint, message,
};

use crate::core::events::Direction;
use crate::core::monitor::MonitorFrame;
use crate::core::session::Info;
use crate::core::transport::{self, CircuitId, Datagram, EngineError};
use crate::types::netrom::{self, routing};
use crate::types::{arngll, port, rose, station};

/// Why something the engine said cannot be named in usrv's terms.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Error {
    /// A field the interface requires the engine to set was not set.
    #[error("the engine named no {0}")]
    Absent(&'static str),
    /// A callsign the engine sent is not one.
    #[error("\"{callsign}\" is not a station: {source}")]
    NotAStation {
        /// The callsign as the engine spelled it.
        callsign: String,
        /// Why it is not a callsign.
        source: station::Error,
    },
    /// An SSID outside the four bits AX.25 gives it.
    #[error("SSID {0} is out of range (0-15)")]
    Ssid(u32),
    /// A PID that is not a byte.
    #[error("PID {0} is not a byte")]
    Pid(u32),
    #[error("the engine named direction {0}, which is neither inbound nor outbound")]
    Direction(i32),
    #[error("the engine says the frame went on the air {0} times")]
    Tries(u32),
    #[error("the engine named reset reason {0}, which is not one")]
    ResetReason(i32),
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
    #[error("\"{address}\" is not an X.121 address: {source}")]
    NotAnX121 { address: String, source: rose::Error },
    #[error("\"{address}\" is not a HAM-64 address: {source}")]
    NotAHam { address: String, source: arngll::Error },
    #[error("\"{0}\" is not a socket address")]
    NotASocket(String),
    #[error("the engine named a time usrv cannot represent: {0}")]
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
            ports: listener.ports.clone(),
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
            remote: circuit.remote.as_ref().ok_or(Error::Absent("remote"))?.try_into()?,
            local: circuit.local.as_ref().ok_or(Error::Absent("local"))?.try_into()?,
            user: circuit.user.as_ref().map(station::Id::try_from).transpose()?,
            port: circuit.port.clone(),
            opened: at_unix_ms(circuit.opened_unix_ms)?,
            inbound: circuit.inbound,
        })
    }
}

fn at_unix_ms(ms: i64) -> Result<jiff::Timestamp, Error> {
    jiff::Timestamp::from_millisecond(ms).map_err(|_| Error::Time(ms))
}

fn ham(address: Option<&HamAddress>, what: &'static str) -> Result<arngll::Address, Error> {
    let address = &address.ok_or(Error::Absent(what))?.address;
    arngll::Address::parse(address)
        .map_err(|source| Error::NotAHam { address: address.clone(), source })
}

impl TryFrom<&usession::Message> for Datagram {
    type Error = Error;

    fn try_from(received: &usession::Message) -> Result<Self, Error> {
        let port = received.port.clone();
        let at = at_unix_ms(received.at_unix_ms)?;
        let payload = bytes::Bytes::from(received.payload.clone());
        match received.addressing.as_ref() {
            Some(message::Addressing::Ax25(ax25)) => {
                let pid = ax25.pid.ok_or(Error::Absent("PID"))?;
                Ok(Self::Ui {
                    port,
                    src: ax25.src.as_ref().ok_or(Error::Absent("source"))?.try_into()?,
                    dst: ax25.dst.as_ref().ok_or(Error::Absent("destination"))?.try_into()?,
                    via: ax25.via.iter().map(station::Id::try_from).collect::<Result<_, _>>()?,
                    pid: u8::try_from(pid).map_err(|_| Error::Pid(pid))?,
                    payload,
                    at,
                })
            }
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

fn relay(
    arngll: &usession::ArngllDatagram,
) -> Result<Option<(arngll::Address, arngll::Direction)>, Error> {
    let Some(relay) = arngll.relay.as_ref() else { return Ok(None) };
    let direction = match usession::Direction::try_from(arngll.direction) {
        Ok(usession::Direction::Inbound) => arngll::Direction::Inbound,
        Ok(usession::Direction::Outbound) => arngll::Direction::Outbound,
        Ok(usession::Direction::Unspecified) => return Err(Error::Absent("direction")),
        Err(_) => return Err(Error::Direction(arngll.direction)),
    };
    Ok(Some((ham(Some(relay), "relay")?, direction)))
}

impl TryFrom<&usession::Reset> for crate::protocol::transport::Reset {
    type Error = Error;

    fn try_from(reset: &usession::Reset) -> Result<Self, Error> {
        let reason = match usession::ResetReason::try_from(reset.reason) {
            Ok(usession::ResetReason::Remote) => crate::protocol::transport::ResetReason::Remote,
            Ok(usession::ResetReason::Unspecified) => return Err(Error::Absent("reset reason")),
            Err(_) => return Err(Error::ResetReason(reset.reason)),
        };
        Ok(Self { reason, detail: reset.detail.clone() })
    }
}

impl TryFrom<&SendMsgReply> for transport::Sent {
    type Error = Error;

    fn try_from(reply: &SendMsgReply) -> Result<Self, Error> {
        Ok(Self {
            acknowledged: reply.acknowledged,
            tries: NonZeroU32::new(reply.tries).ok_or(Error::Tries(reply.tries))?,
        })
    }
}

impl TryFrom<&MonitoredFrame> for MonitorFrame {
    type Error = Error;

    fn try_from(frame: &MonitoredFrame) -> Result<Self, Error> {
        Ok(Self {
            port: frame.port.clone(),
            direction: if frame.transmitted { Direction::Tx } else { Direction::Rx },
            raw: bytes::Bytes::from(frame.frame.clone()),
            timestamp: at_unix_ms(frame.at_unix_ms)?,
        })
    }
}

/// The engine's status, as usrv reads it.
///
/// An entry usrv cannot name is dropped with a warning, as in
/// [`tables`].
pub fn status(reply: &StatusReply) -> transport::Status {
    transport::Status { listeners: kept(&reply.listeners), circuits: kept(&reply.circuits) }
}

fn kept<'a, W, T: TryFrom<&'a W, Error = Error>>(wire: &'a [W]) -> Vec<T> {
    wire.iter()
        .filter_map(|entry| match T::try_from(entry) {
            Ok(parsed) => Some(parsed),
            Err(e) => {
                log::warn!("the engine reported something usrv cannot name: {e}");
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
            station: dest.station.as_ref().ok_or(Error::Absent("destination"))?.try_into()?,
            alias,
            neighbor: dest.neighbor.as_ref().ok_or(Error::Absent("neighbor"))?.try_into()?,
            quality: quality(dest.quality)?,
            word,
            port: dest.port.clone(),
        })
    }
}

impl TryFrom<&Neighbor> for routing::Neighbor {
    type Error = Error;

    fn try_from(neighbor: &Neighbor) -> Result<Self, Error> {
        Ok(Self {
            station: neighbor.station.as_ref().ok_or(Error::Absent("neighbor"))?.try_into()?,
            port: neighbor.port.clone(),
            quality: quality(neighbor.quality)?,
            locked: neighbor.locked,
        })
    }
}

/// The engine's routing tables, as usrv reads them.
///
/// An entry usrv cannot name is dropped with a warning rather than
/// failing the whole reply, as a port is in [`offered`].
pub fn tables(reply: &RoutesReply) -> routing::Tables {
    routing::Tables { destinations: kept(&reply.destinations), neighbors: kept(&reply.neighbors) }
}

impl From<&station::Id> for Station {
    fn from(id: &station::Id) -> Self {
        Self { callsign: id.callsign().to_owned(), ssid: u32::from(id.ssid().as_u8()) }
    }
}

impl TryFrom<&Station> for station::Id {
    type Error = Error;

    fn try_from(station: &Station) -> Result<Self, Error> {
        let ssid = u8::try_from(station.ssid)
            .ok()
            .and_then(station::Ssid::from_repr)
            .ok_or(Error::Ssid(station.ssid))?;
        Self::new(&station.callsign, ssid)
            .map_err(|source| Error::NotAStation { callsign: station.callsign.clone(), source })
    }
}

impl From<&transport::Endpoint> for Endpoint {
    fn from(endpoint: &transport::Endpoint) -> Self {
        let endpoint = match endpoint {
            transport::Endpoint::Ax25 { port, dst, via, src } => {
                endpoint::Endpoint::Ax25(Ax25Endpoint {
                    dst: Some(dst.into()),
                    src: Some(src.into()),
                    via: via.iter().map(Station::from).collect(),
                    port: port.clone(),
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
                    dst: Some(X121 { address: dst.as_str().to_owned() }),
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

pub(super) fn settled_on(established: &Established) -> Option<String> {
    established.port.clone()
}

impl TryFrom<&Established> for Info {
    type Error = Error;

    fn try_from(established: &Established) -> Result<Self, Error> {
        let protocol = spoken(established)?;
        Ok(Self {
            remote: established.remote.as_ref().ok_or(Error::Absent("caller"))?.try_into()?,
            local: established
                .local
                .as_ref()
                .ok_or(Error::Absent("address dialled"))?
                .try_into()?,
            user: established.user.as_ref().map(station::Id::try_from).transpose()?,
            authenticated: established.authenticated,
            local_echo: established.local_echo,
            protocol,
            port: settled_on(established),
            circuit: CircuitId(established.circuit_id),
            service: None,
        })
    }
}

/// The ports the engine offers, as usrv numbers them.
///
/// A port past the last usrv can number is dropped with a warning
/// rather than failing the whole reply: the operator can still use
/// the ports usrv can name.
pub fn offered(reply: &PortsReply) -> BTreeMap<port::Num, transport::Port> {
    reply
        .ports
        .iter()
        .enumerate()
        .filter_map(|(at, p)| {
            let num = match u16::try_from(at + 1).ok().and_then(port::Num::new) {
                Some(num) => num,
                None => {
                    log::warn!("{:?} is past the last port usrv can number", p.name);
                    return None;
                }
            };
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
                    name: p.name.clone(),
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
mod tests {
    use super::*;
    use crate::types::rose;
    use usession::HamAddress;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn port(n: u16) -> port::Num {
        port::Num::new(n).unwrap()
    }

    fn station(callsign: &str, ssid: u32) -> Station {
        Station { callsign: callsign.to_owned(), ssid }
    }

    fn at(callsign: &str, ssid: u32) -> Address {
        Address { address: Some(address::Address::Station(station(callsign, ssid))) }
    }

    #[test]
    fn a_station_id_puts_its_callsign_and_ssid_on_the_wire() {
        assert_eq!(Station::from(&id("VK2DOT-5")), station("VK2DOT", 5));
        assert_eq!(Station::from(&id("N7LEM")), station("N7LEM", 0));
    }

    #[test]
    fn a_station_the_engine_names_reads_back_as_a_station_id() {
        assert_eq!(station::Id::try_from(&station("VK2DOT", 5)).unwrap(), id("VK2DOT-5"));
        assert_eq!(station::Id::try_from(&station("N7LEM", 0)).unwrap(), id("N7LEM"));
    }

    #[test]
    fn an_ssid_out_of_range_is_reported_rather_than_truncated() {
        assert_eq!(station::Id::try_from(&station("N7LEM", 16)).unwrap_err(), Error::Ssid(16));
        assert_eq!(
            station::Id::try_from(&station("N7LEM", 16)).unwrap_err().to_string(),
            "SSID 16 is out of range (0-15)"
        );
    }

    #[test]
    fn a_callsign_that_is_not_one_is_reported_with_what_the_engine_said() {
        assert_eq!(
            station::Id::try_from(&station("TOOLONGCALL", 0)).unwrap_err(),
            Error::NotAStation {
                callsign: "TOOLONGCALL".to_owned(),
                source: station::Error::TooLong("TOOLONGCALL".to_owned()),
            }
        );
    }

    #[test]
    fn an_address_the_engine_leaves_unset_is_reported_absent() {
        assert_eq!(
            transport::Address::try_from(&Address { address: None }).unwrap_err(),
            Error::Absent("address")
        );
    }

    #[test]
    fn an_ax25_call_names_its_port_its_digipeaters_and_where_it_is_placed_from() {
        let endpoint = transport::Endpoint::Ax25 {
            port: Some("udp0".to_owned()),
            dst: id("VK2DOT"),
            via: vec![id("N1CALL"), id("N2CALL-2")],
            src: id("N7LEM-1"),
        };
        assert_eq!(
            Endpoint::from(&endpoint),
            Endpoint {
                endpoint: Some(endpoint::Endpoint::Ax25(Ax25Endpoint {
                    dst: Some(station("VK2DOT", 0)),
                    src: Some(station("N7LEM", 1)),
                    via: vec![station("N1CALL", 0), station("N2CALL", 2)],
                    port: Some("udp0".to_owned()),
                })),
            }
        );
    }

    #[test]
    fn a_netrom_call_names_the_node_and_the_operator_it_is_opened_for() {
        let endpoint = transport::Endpoint::Netrom { dst: id("VK2DOT"), user: id("N7LEM") };
        assert_eq!(
            Endpoint::from(&endpoint),
            Endpoint {
                endpoint: Some(endpoint::Endpoint::Netrom(NetromEndpoint {
                    dst: Some(station("VK2DOT", 0)),
                    user: Some(station("N7LEM", 0)),
                })),
            }
        );
    }

    #[test]
    fn a_rose_call_names_the_number_the_operator_and_the_callsign_it_calls_there() {
        let endpoint = transport::Endpoint::Rose {
            dst: rose::Address::parse("2043651001").unwrap(),
            user: id("N7LEM"),
            called: None,
        };
        assert_eq!(
            Endpoint::from(&endpoint),
            Endpoint {
                endpoint: Some(endpoint::Endpoint::Rose(RoseEndpoint {
                    dst: Some(X121 { address: "2043651001".to_owned() }),
                    user: Some(station("N7LEM", 0)),
                    called: None,
                })),
            }
        );
        let to_a_callsign = transport::Endpoint::Rose {
            dst: rose::Address::parse("2043651001").unwrap(),
            user: id("N7LEM"),
            called: Some(id("VK2DOT-9")),
        };
        assert_eq!(
            Endpoint::from(&to_a_callsign),
            Endpoint {
                endpoint: Some(endpoint::Endpoint::Rose(RoseEndpoint {
                    dst: Some(X121 { address: "2043651001".to_owned() }),
                    user: Some(station("N7LEM", 0)),
                    called: Some(station("VK2DOT", 9)),
                })),
            }
        );
    }

    #[test]
    fn a_failure_says_why_and_keeps_what_the_engine_added() {
        let failed = Failed {
            reason: FailureReason::NoRoute as i32,
            detail: "nothing heard from VK2DOT".to_owned(),
        };
        assert_eq!(
            EngineError::from(&failed),
            EngineError::Failed("no route: nothing heard from VK2DOT".to_owned())
        );
    }

    #[test]
    fn every_failure_reason_reads_as_something_an_operator_can_act_on() {
        let text = |reason: FailureReason| match EngineError::from(&Failed {
            reason: reason as i32,
            detail: String::new(),
        }) {
            EngineError::Failed(text) => text,
            other => panic!("expected a failure, got {other:?}"),
        };
        assert_eq!(text(FailureReason::NoRoute), "no route");
        assert_eq!(text(FailureReason::Refused), "refused");
        assert_eq!(text(FailureReason::Timeout), "timed out");
        assert_eq!(text(FailureReason::Busy), "busy");
        assert_eq!(text(FailureReason::NoSuchPort), "no such port");
        assert_eq!(text(FailureReason::NotSupported), "the engine does not speak that protocol");
        assert_eq!(text(FailureReason::NoSuchListener), "the listener is gone");
        assert_eq!(text(FailureReason::AlreadyLinked), "already linked to that station");
        assert_eq!(text(FailureReason::EngineFull), "the engine has no room for another link");
        assert_eq!(text(FailureReason::Unspecified), "refused without a reason");
    }

    #[test]
    fn what_a_circuit_is_spoken_over_is_its_protocol_and_none_is_refused() {
        let spoken_as = |protocol: Protocol| {
            spoken(&Established { protocol: protocol as i32, ..Default::default() })
        };
        assert_eq!(spoken_as(Protocol::Ax25).unwrap(), transport::Protocol::Ax25);
        assert_eq!(spoken_as(Protocol::Netrom).unwrap(), transport::Protocol::Netrom);
        assert_eq!(spoken_as(Protocol::Inp3).unwrap(), transport::Protocol::Inp3);
        assert_eq!(spoken_as(Protocol::Rose).unwrap(), transport::Protocol::Rose);
        assert_eq!(spoken_as(Protocol::Unspecified).unwrap_err(), Error::NoProtocol);
    }

    #[test]
    fn an_established_circuit_reports_what_the_caller_dialled() {
        let established = Established {
            circuit_id: 7,
            protocol: Protocol::Ax25 as i32,
            port: Some("vhf1".to_owned()),
            remote: Some(at("VK2DOT", 0)),
            local: Some(at("LEMBBS", 0)),
            user: None,
            authenticated: false,
            local_echo: false,
        };
        let info = Info::try_from(&established).unwrap();
        assert_eq!(info.user, None);
        assert_eq!(info.remote, transport::Address::Station(id("VK2DOT")));
        assert_eq!(info.local, transport::Address::Station(id("LEMBBS")));
        assert_eq!(info.protocol, transport::Protocol::Ax25);
        assert_eq!(info.port.as_deref(), Some("vhf1"));
        assert_eq!(info.circuit, CircuitId(7));
    }

    #[test]
    fn a_rose_call_arrives_with_the_numbers_at_each_end() {
        let number = |digits: &str| Address {
            address: Some(address::Address::X121(X121 { address: digits.to_owned() })),
        };
        let established = Established {
            circuit_id: 9,
            protocol: Protocol::Rose as i32,
            port: None,
            remote: Some(number("2080110001")),
            local: Some(number("2043651001")),
            user: Some(station("VK2DOT", 5)),
            authenticated: false,
            local_echo: false,
        };
        let info = Info::try_from(&established).unwrap();
        assert_eq!(info.user, Some(id("VK2DOT-5")));
        assert_eq!(
            info.remote,
            transport::Address::X121(rose::Address::parse("2080110001").unwrap())
        );
        assert_eq!(
            info.local,
            transport::Address::X121(rose::Address::parse("2043651001").unwrap())
        );
        assert_eq!(info.protocol, transport::Protocol::Rose);
        assert_eq!(info.port, None);
    }

    #[test]
    fn a_terminal_circuit_names_its_sockets_and_the_callsign_that_logged_in() {
        let socket = |text: &str| Address {
            address: Some(address::Address::Socket(usession::Socket { address: text.to_owned() })),
        };
        for (wire, protocol) in [
            (Protocol::Telnet, transport::Protocol::Telnet),
            (Protocol::Ssh, transport::Protocol::Ssh),
            (Protocol::Sftp, transport::Protocol::Sftp),
        ] {
            let established = Established {
                circuit_id: 3,
                protocol: wire as i32,
                port: None,
                remote: Some(socket("192.0.2.7:40522")),
                local: Some(socket("[::]:8010")),
                user: Some(station("K1ABC", 0)),
                authenticated: false,
                local_echo: false,
            };
            let info = Info::try_from(&established).unwrap();
            assert_eq!(info.protocol, protocol);
            assert_eq!(info.remote, transport::Address::Socket("192.0.2.7:40522".parse().unwrap()));
            assert_eq!(info.local, transport::Address::Socket("[::]:8010".parse().unwrap()));
            assert_eq!(info.user, Some(id("K1ABC")));
        }
        let established = Established {
            circuit_id: 3,
            protocol: Protocol::Telnet as i32,
            port: None,
            remote: Some(socket("not a socket")),
            local: Some(socket("[::]:8010")),
            user: Some(station("K1ABC", 0)),
            authenticated: false,
            local_echo: false,
        };
        assert_eq!(
            Info::try_from(&established).unwrap_err().to_string(),
            "\"not a socket\" is not a socket address"
        );
    }

    #[test]
    fn a_circuit_bound_to_no_port_reports_none() {
        let established = Established {
            circuit_id: 7,
            protocol: Protocol::Netrom as i32,
            port: None,
            remote: Some(at("VK2DOT", 0)),
            local: Some(at("N7LEM", 0)),
            user: None,
            authenticated: false,
            local_echo: false,
        };
        let info = Info::try_from(&established).unwrap();
        assert_eq!(info.port, None);
        assert_eq!(info.protocol, transport::Protocol::Netrom);
    }

    #[test]
    fn a_circuit_that_names_no_caller_is_an_error() {
        let established = Established {
            circuit_id: 7,
            protocol: Protocol::Ax25 as i32,
            port: None,
            remote: None,
            local: Some(at("N7LEM", 0)),
            user: None,
            authenticated: false,
            local_echo: false,
        };
        assert_eq!(Info::try_from(&established).unwrap_err(), Error::Absent("caller"));
    }

    #[test]
    fn the_routing_tables_read_back_in_usrvs_terms_and_drop_what_they_cannot_name() {
        let reply = RoutesReply {
            destinations: vec![
                usession::Destination {
                    station: Some(station("VK3XYZ", 0)),
                    alias: Some(usession::Alias { alias: "MELB".into() }),
                    neighbor: Some(station("VK2DOT", 2)),
                    quality: 192,
                    obsolescence: 6,
                    port: "vhf0".to_owned(),
                    hops: None,
                    rtt_ms: None,
                },
                usession::Destination {
                    station: Some(station("VK4QQQ", 0)),
                    alias: Some(usession::Alias { alias: String::new() }),
                    neighbor: Some(station("VK2DOT", 2)),
                    quality: 250,
                    obsolescence: 0,
                    port: "vhf0".to_owned(),
                    hops: Some(2),
                    rtt_ms: Some(1230),
                },
                usession::Destination {
                    station: Some(station("VK2ABC", 0)),
                    alias: Some(usession::Alias { alias: String::new() }),
                    neighbor: Some(station("VK2DOT", 2)),
                    quality: 0,
                    obsolescence: 6,
                    port: "vhf0".to_owned(),
                    hops: None,
                    rtt_ms: None,
                },
            ],
            neighbors: vec![
                usession::Neighbor {
                    station: Some(station("VK2DOT", 2)),
                    port: "vhf0".to_owned(),
                    quality: 192,
                    locked: true,
                },
                usession::Neighbor {
                    station: None,
                    port: "vhf0".to_owned(),
                    quality: 192,
                    locked: false,
                },
            ],
        };
        assert_eq!(
            tables(&reply),
            routing::Tables {
                destinations: vec![
                    routing::Destination {
                        station: id("VK3XYZ"),
                        alias: Some(netrom::Alias::parse("MELB").unwrap()),
                        neighbor: id("VK2DOT-2"),
                        quality: routing::Quality::new(192).unwrap(),
                        word: routing::Word::Netrom { obsolescence: 6 },
                        port: "vhf0".to_owned(),
                    },
                    routing::Destination {
                        station: id("VK4QQQ"),
                        alias: None,
                        neighbor: id("VK2DOT-2"),
                        quality: routing::Quality::new(250).unwrap(),
                        word: routing::Word::Inp3 {
                            hops: 2,
                            rtt: std::time::Duration::from_millis(1230),
                        },
                        port: "vhf0".to_owned(),
                    },
                ],
                neighbors: vec![routing::Neighbor {
                    station: id("VK2DOT-2"),
                    port: "vhf0".to_owned(),
                    quality: routing::Quality::new(192).unwrap(),
                    locked: true,
                }],
            }
        );
    }

    #[test]
    fn an_inp3_route_says_both_its_hops_and_its_time_or_is_not_one() {
        let route = |hops: Option<u32>, rtt_ms: Option<u32>| usession::Destination {
            station: Some(station("VK4QQQ", 0)),
            alias: None,
            neighbor: Some(station("VK2DOT", 2)),
            quality: 250,
            obsolescence: 0,
            port: "vhf0".to_owned(),
            hops,
            rtt_ms,
        };
        assert_eq!(
            routing::Destination::try_from(&route(Some(2), None)).unwrap_err(),
            Error::Absent("round trip time")
        );
        assert_eq!(
            routing::Destination::try_from(&route(None, Some(1230))).unwrap_err(),
            Error::Absent("hops")
        );
        assert_eq!(
            routing::Destination::try_from(&route(Some(300), Some(1230))).unwrap_err(),
            Error::Hops(300)
        );
    }

    #[test]
    fn every_address_family_the_engine_names_has_a_parsed_form() {
        let x121 = Address {
            address: Some(address::Address::X121(X121 { address: "2043651001".into() })),
        };
        assert_eq!(
            transport::Address::try_from(&x121).unwrap(),
            transport::Address::X121(rose::Address::parse("2043651001").unwrap())
        );
        assert_eq!(
            transport::Address::try_from(&at("VK2DOT", 7)).unwrap(),
            transport::Address::Station(id("VK2DOT-7"))
        );
        let bad = Address { address: Some(address::Address::X121(X121 { address: "12".into() })) };
        assert_eq!(
            transport::Address::try_from(&bad).unwrap_err().to_string(),
            "\"12\" is not an X.121 address: ROSE address must be 10 digits, got 2"
        );
    }

    #[test]
    fn the_engines_status_reads_back_in_usrvs_terms_and_drops_what_it_cannot_name() {
        let reply = StatusReply {
            listeners: vec![
                usession::ListenerStatus {
                    listener: 1,
                    protocol: Protocol::Ax25 as i32,
                    address: Some(at("N7LEM", 0)),
                    ports: vec!["vhf0".to_owned(), "vhf1".to_owned()],
                    backlog: 4,
                    pending: 1,
                },
                usession::ListenerStatus {
                    listener: 2,
                    protocol: Protocol::Rose as i32,
                    address: None,
                    ports: Vec::new(),
                    backlog: 4,
                    pending: 0,
                },
                usession::ListenerStatus {
                    listener: 3,
                    protocol: Protocol::Unspecified as i32,
                    address: None,
                    ports: Vec::new(),
                    backlog: 4,
                    pending: 0,
                },
            ],
            circuits: vec![
                usession::CircuitStatus {
                    circuit_id: 7,
                    protocol: Protocol::Ax25 as i32,
                    remote: Some(at("VK2DOT", 2)),
                    local: Some(at("N7LEM", 0)),
                    port: Some("vhf0".to_owned()),
                    opened_unix_ms: 1_800_000_000_000,
                    inbound: true,
                    user: None,
                },
                usession::CircuitStatus {
                    circuit_id: 8,
                    protocol: Protocol::Netrom as i32,
                    remote: None,
                    local: Some(at("N7LEM", 0)),
                    port: None,
                    opened_unix_ms: 1_800_000_000_000,
                    inbound: false,
                    user: Some(station("VK2DOT", 5)),
                },
            ],
        };
        assert_eq!(
            status(&reply),
            transport::Status {
                listeners: vec![
                    transport::ListenerStatus {
                        protocol: transport::Protocol::Ax25,
                        address: Some(transport::Address::Station(id("N7LEM"))),
                        ports: vec!["vhf0".to_owned(), "vhf1".to_owned()],
                        backlog: 4,
                        pending: 1,
                    },
                    transport::ListenerStatus {
                        protocol: transport::Protocol::Rose,
                        address: None,
                        ports: Vec::new(),
                        backlog: 4,
                        pending: 0,
                    },
                ],
                circuits: vec![transport::CircuitStatus {
                    circuit: CircuitId(7),
                    protocol: transport::Protocol::Ax25,
                    remote: transport::Address::Station(id("VK2DOT-2")),
                    local: transport::Address::Station(id("N7LEM")),
                    user: None,
                    port: Some("vhf0".to_owned()),
                    opened: jiff::Timestamp::from_millisecond(1_800_000_000_000).unwrap(),
                    inbound: true,
                }],
            }
        );
    }

    #[test]
    fn a_received_datagram_has_its_addressing_port_payload_and_time() {
        let ui = usession::Message {
            port: "vhf0".to_owned(),
            addressing: Some(message::Addressing::Ax25(usession::Ax25Datagram {
                src: Some(station("W1AW", 0)),
                dst: Some(station("APRS", 0)),
                via: vec![station("WIDE1", 1)],
                pid: Some(0xF0),
            })),
            payload: b"!4200.00N/07200.00W#".to_vec(),
            at_unix_ms: 1_800_000_000_000,
        };
        assert_eq!(
            Datagram::try_from(&ui).unwrap(),
            Datagram::Ui {
                port: "vhf0".to_owned(),
                src: id("W1AW"),
                dst: id("APRS"),
                via: vec![id("WIDE1-1")],
                pid: 0xF0,
                payload: bytes::Bytes::from_static(b"!4200.00N/07200.00W#"),
                at: jiff::Timestamp::from_millisecond(1_800_000_000_000).unwrap(),
            }
        );
        let unsaid = usession::Message {
            addressing: Some(message::Addressing::Ax25(usession::Ax25Datagram {
                src: Some(station("W1AW", 0)),
                dst: Some(station("NODES", 0)),
                via: Vec::new(),
                pid: None,
            })),
            ..ui.clone()
        };
        assert_eq!(Datagram::try_from(&unsaid).unwrap_err(), Error::Absent("PID"));
        let not_a_byte = usession::Message {
            addressing: Some(message::Addressing::Ax25(usession::Ax25Datagram {
                src: Some(station("W1AW", 0)),
                dst: Some(station("NODES", 0)),
                via: Vec::new(),
                pid: Some(0x100),
            })),
            ..ui.clone()
        };
        assert_eq!(Datagram::try_from(&not_a_byte).unwrap_err(), Error::Pid(0x100));
        let arngll = usession::Message {
            port: "vhf1".to_owned(),
            addressing: Some(message::Addressing::Arngll(usession::ArngllDatagram {
                src: Some(HamAddress { address: "N7LEM/1".into() }),
                dst: Some(HamAddress { address: "VK2DOT".into() }),
                relay: None,
                direction: usession::Direction::Unspecified as i32,
            })),
            payload: b"hi".to_vec(),
            at_unix_ms: 1_800_000_000_000,
        };
        assert_eq!(
            Datagram::try_from(&arngll).unwrap(),
            Datagram::Arngll {
                port: "vhf1".to_owned(),
                src: arngll::Address::parse("N7LEM/1").unwrap(),
                dst: arngll::Address::parse("VK2DOT").unwrap(),
                relay: None,
                payload: bytes::Bytes::from_static(b"hi"),
                at: jiff::Timestamp::from_millisecond(1_800_000_000_000).unwrap(),
            }
        );
        let unaddressed = usession::Message { addressing: None, ..ui };
        assert_eq!(Datagram::try_from(&unaddressed).unwrap_err(), Error::Absent("addressing"));
    }

    #[test]
    fn an_arngll_message_names_its_relay_and_which_way_it_was_going() {
        let through = |direction: i32| usession::Message {
            port: "vhf1".to_owned(),
            addressing: Some(message::Addressing::Arngll(usession::ArngllDatagram {
                src: Some(HamAddress { address: "N7LEM".into() }),
                dst: Some(HamAddress { address: "VK2DOT".into() }),
                relay: Some(HamAddress { address: "VK3XX".into() }),
                direction,
            })),
            payload: b"hi".to_vec(),
            at_unix_ms: 1_800_000_000_000,
        };
        let sent_on = Datagram::try_from(&through(usession::Direction::Outbound as i32)).unwrap();
        assert_eq!(
            sent_on,
            Datagram::Arngll {
                port: "vhf1".to_owned(),
                src: arngll::Address::parse("N7LEM").unwrap(),
                dst: arngll::Address::parse("VK2DOT").unwrap(),
                relay: Some((
                    arngll::Address::parse("VK3XX").unwrap(),
                    arngll::Direction::Outbound
                )),
                payload: bytes::Bytes::from_static(b"hi"),
                at: jiff::Timestamp::from_millisecond(1_800_000_000_000).unwrap(),
            }
        );
        let Datagram::Arngll { relay, .. } =
            Datagram::try_from(&through(usession::Direction::Inbound as i32)).unwrap()
        else {
            panic!("an ARNGLL datagram");
        };
        assert_eq!(relay.map(|(_, direction)| direction), Some(arngll::Direction::Inbound));
        assert_eq!(
            Datagram::try_from(&through(usession::Direction::Unspecified as i32)).unwrap_err(),
            Error::Absent("direction")
        );
        assert_eq!(Datagram::try_from(&through(7)).unwrap_err(), Error::Direction(7));
    }

    #[test]
    fn a_send_reports_whether_it_was_acknowledged_and_on_which_try() {
        assert_eq!(
            transport::Sent::try_from(&SendMsgReply { acknowledged: true, tries: 2 }).unwrap(),
            transport::Sent { acknowledged: true, tries: NonZeroU32::new(2).unwrap() }
        );
        assert_eq!(
            transport::Sent::try_from(&SendMsgReply { acknowledged: false, tries: 0 }).unwrap_err(),
            Error::Tries(0)
        );
    }

    #[test]
    fn a_monitored_frame_is_the_bytes_the_port_the_direction_and_the_time() {
        let heard = MonitoredFrame {
            port: "vhf1".to_owned(),
            src: Some(station("VK2DOT", 0)),
            dst: Some(station("N7LEM", 0)),
            via: Vec::new(),
            frame: vec![0x9c, 0x6e, 0x98, 0x8a, 0x9a, 0x40, 0x60],
            at_unix_ms: 1_800_000_000_500,
            transmitted: false,
            protocol: usession::FrameProtocol::Ax25 as i32,
        };
        assert_eq!(
            MonitorFrame::try_from(&heard).unwrap(),
            MonitorFrame {
                port: "vhf1".to_owned(),
                direction: Direction::Rx,
                raw: bytes::Bytes::from_static(&[0x9c, 0x6e, 0x98, 0x8a, 0x9a, 0x40, 0x60]),
                timestamp: jiff::Timestamp::from_millisecond(1_800_000_000_500).unwrap(),
            }
        );
    }

    #[test]
    fn usrv_numbers_the_ports_by_the_order_the_engine_reports_them() {
        let wire = |name: &str, station| usession::Port {
            name: name.into(),
            station,
            modem: "tw".into(),
            channel: name.into(),
        };
        let reply = PortsReply {
            ports: vec![
                wire("70cm", Some(usession::Station { callsign: "N7LEM".into(), ssid: 2 })),
                wire("2m", None),
                wire("bad", Some(usession::Station { callsign: "not a call".into(), ssid: 0 })),
            ],
        };
        let described = |num: u16, name: &str, station: Option<&str>| transport::Port {
            name: name.into(),
            num: port(num),
            station: station.map(|s| station::Id::parse(s).unwrap()),
            modem: "tw".into(),
            channel: name.into(),
        };
        assert_eq!(
            offered(&reply),
            BTreeMap::from([
                (port(1), described(1, "70cm", Some("N7LEM-2"))),
                (port(2), described(2, "2m", None)),
                (port(3), described(3, "bad", None)),
            ]),
            "the first port the engine reports is port 1, whatever it is called"
        );
        assert_eq!(offered(&PortsReply { ports: Vec::new() }), BTreeMap::new());
    }

    #[test]
    fn an_arrival_says_whether_the_caller_proved_the_callsign() {
        let telnet = |authenticated| Established {
            circuit_id: 3,
            protocol: Protocol::Telnet as i32,
            port: None,
            remote: Some(Address {
                address: Some(address::Address::Socket(usession::Socket {
                    address: "127.0.0.1:40000".to_owned(),
                })),
            }),
            local: Some(Address {
                address: Some(address::Address::Socket(usession::Socket {
                    address: "127.0.0.1:8010".to_owned(),
                })),
            }),
            user: Some(station("K1ABC", 0)),
            authenticated,
            local_echo: false,
        };
        assert!(Info::try_from(&telnet(true)).unwrap().authenticated);
        assert!(!Info::try_from(&telnet(false)).unwrap().authenticated);
    }
}
