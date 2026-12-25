// SPDX-License-Identifier: ISC

//! The interface between the station and packetd for placing calls.
//!
//! Design: [extraction](/docs/Archive/extraction.md)
//!
//! The station does not handle frames.  Everything below the session layer
//! (AX.25 links, NET/ROM circuits, digipeating, timers) is in packetd, on
//! the far side of this interface.  The bytes of each connection flow
//! through [`crate::circuit::Circuit`].

use std::collections::BTreeMap;

use crate::rose;
use crate::station;
use crate::types::port;

/// An outbound call: where it goes, and over which protocol.
///
/// Each protocol needs different things and names the caller differently,
/// so each has its own variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// A connected-mode AX.25 link on one port, optionally digipeated.
    /// `src` is the source address in the frames: the node's callsign, or a
    /// service's own.
    Ax25 {
        /// The packetd port to transmit on, by name.  `None` leaves the
        /// choice to packetd.  A call to an address this station answers at
        /// needs that, because it is served over the loopback and no port
        /// transmits it.
        port: Option<port::Name>,
        /// The station being called.
        dst: station::Id,
        /// Digipeaters to route through, in order.
        via: Vec<station::Id>,
        /// The address the call is placed from.
        src: station::Id,
    },
    /// A NET/ROM circuit.  packetd routes it, by NET/ROM or INP3, so no
    /// port is named.  `user` is the operator the circuit is opened for.
    /// NET/ROM delivers it to the far end, so the answering node knows who
    /// is calling.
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Called {
    Ax25 { port: Option<port::Name>, dst: station::Id, via: Vec<station::Id> },
    Netrom { dst: station::Id },
    Rose { dst: rose::Address, called: Option<station::Id> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CircuitId(pub u64);

impl std::fmt::Display for CircuitId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
pub enum Protocol {
    #[strum(serialize = "AX.25")]
    Ax25,
    #[strum(serialize = "NET/ROM")]
    Netrom,
    #[strum(serialize = "ROSE")]
    Rose,
    Telnet,
    #[strum(serialize = "SSH")]
    Ssh,
    #[strum(serialize = "SFTP")]
    Sftp,
    #[strum(serialize = "HTTP")]
    Http,
}

impl Protocol {
    pub fn env_word(self) -> &'static str {
        match self {
            Self::Ax25 => "AX.25",
            Self::Netrom => "NET/ROM",
            Self::Rose => "ROSE",
            Self::Telnet => "telnet",
            Self::Ssh => "ssh",
            Self::Sftp => "sftp",
            Self::Http => "http",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} names no protocol")]
pub struct NotAProtocol(String);

impl std::str::FromStr for Protocol {
    type Err = NotAProtocol;

    fn from_str(word: &str) -> Result<Self, NotAProtocol> {
        match word {
            "AX.25" => Ok(Self::Ax25),
            "NET/ROM" => Ok(Self::Netrom),
            "ROSE" => Ok(Self::Rose),
            "telnet" => Ok(Self::Telnet),
            "ssh" => Ok(Self::Ssh),
            "sftp" => Ok(Self::Sftp),
            "http" => Ok(Self::Http),
            _ => Err(NotAProtocol(word.to_owned())),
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

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a station, an X.121 number or a socket address")]
pub struct NotAnAddress(String);

impl std::str::FromStr for Address {
    type Err = NotAnAddress;

    fn from_str(text: &str) -> Result<Self, NotAnAddress> {
        if let Ok(socket) = text.parse() {
            return Ok(Self::Socket(socket));
        }
        if let Ok(number) = rose::Address::parse(text) {
            return Ok(Self::X121(number));
        }
        station::Id::parse(text).map(Self::Station).map_err(|_| NotAnAddress(text.to_owned()))
    }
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
    pub listeners: usize,
    pub circuits: Vec<CircuitStatus>,
}

impl Endpoint {
    pub fn protocol(&self) -> Protocol {
        match self {
            Self::Ax25 { .. } => Protocol::Ax25,
            Self::Netrom { .. } => Protocol::Netrom,
            Self::Rose { .. } => Protocol::Rose,
        }
    }

    pub fn port(&self) -> Option<port::Name> {
        match self {
            Self::Ax25 { port, .. } => port.clone(),
            Self::Netrom { .. } | Self::Rose { .. } => None,
        }
    }

    pub fn called(&self) -> Called {
        match self {
            Self::Ax25 { port, dst, via, .. } => {
                Called::Ax25 { port: port.clone(), dst: *dst, via: via.clone() }
            }
            Self::Netrom { dst, .. } => Called::Netrom { dst: *dst },
            Self::Rose { dst, called, .. } => Called::Rose { dst: *dst, called: *called },
        }
    }
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.called(), f)
    }
}

impl std::fmt::Display for Called {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            // A call to an address this station answers at names no port,
            // because packetd serves it here.
            Self::Ax25 { port: None, dst, .. } => write!(f, "{dst}"),
            Self::Ax25 { port: Some(port), dst, via } if via.is_empty() => {
                write!(f, "{dst} on port {port}")
            }
            Self::Ax25 { port: Some(port), dst, via } => {
                let path: Vec<String> = via.iter().map(ToString::to_string).collect();
                write!(f, "{dst} on port {port} via {}", path.join(", "))
            }
            Self::Netrom { dst } => write!(f, "{dst}"),
            Self::Rose { dst, called: Some(called) } => write!(f, "{called} at {dst}"),
            Self::Rose { dst, called: None } => write!(f, "{dst}"),
        }
    }
}

/// A port packetd offers, with the operator's name for it and the number
/// urf gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub name: port::Name,
    pub num: port::Num,
}

pub fn numbered(ports: &BTreeMap<port::Num, Port>, name: &port::Name) -> Option<port::Num> {
    ports.values().find(|port| &port.name == name).map(|port| port.num)
}

pub fn sending_ports(
    offered: &BTreeMap<port::Num, Port>,
    wanted: &[port::Name],
) -> Vec<port::Name> {
    if wanted.is_empty() {
        let on_the_air = offered.values().filter(|port| !port.name.is_local());
        return on_the_air.map(|port| port.name.clone()).collect();
    }
    wanted.iter().filter(|name| numbered(offered, name).is_some()).cloned().collect()
}

pub fn named(ports: &BTreeMap<port::Num, Port>, num: port::Num) -> Option<&port::Name> {
    ports.get(&num).map(|port| &port.name)
}

/// packetd offers no port with the number a caller named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no port {0}")]
pub struct NoSuchPort(pub port::Num);

/// Where a call placed by port number goes: over NET/ROM if the caller
/// named no port, or over AX.25 on the packetd port with that number.
pub fn endpoint_for(
    ports: &BTreeMap<port::Num, Port>,
    port: Option<port::Num>,
    local: &station::Id,
    remote: &station::Id,
) -> Result<Endpoint, NoSuchPort> {
    let Some(num) = port else {
        return Ok(Endpoint::Netrom { dst: *remote, user: *local });
    };
    let name = named(ports, num).ok_or(NoSuchPort(num))?.to_owned();
    Ok(Endpoint::Ax25 { port: Some(name), dst: *remote, via: Vec::new(), src: *local })
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn an_endpoint_names_the_station_called_and_both_read_the_same() {
        let udp0 = crate::types::port::Name::parse("udp0").unwrap();
        let number = rose::Address::parse("2043651001").unwrap();
        let (vk2dot, n7lem, via) = (id("VK2DOT"), id("N7LEM"), vec![id("N1CALL"), id("N2CALL")]);
        for (endpoint, called, shown) in [
            (
                Endpoint::Ax25 {
                    port: Some(udp0.clone()),
                    dst: vk2dot,
                    via: via.clone(),
                    src: n7lem,
                },
                Called::Ax25 { port: Some(udp0), dst: vk2dot, via },
                "VK2DOT on port udp0 via N1CALL, N2CALL",
            ),
            (
                Endpoint::Netrom { dst: vk2dot, user: n7lem },
                Called::Netrom { dst: vk2dot },
                "VK2DOT",
            ),
            (
                Endpoint::Rose { dst: number, user: n7lem, called: Some(vk2dot) },
                Called::Rose { dst: number, called: Some(vk2dot) },
                "VK2DOT at 2043651001",
            ),
        ] {
            assert_eq!(endpoint.called(), called);
            assert_eq!(called.to_string(), shown);
            assert_eq!(endpoint.to_string(), shown);
        }
    }

    #[test]
    fn an_endpoint_names_its_protocol_and_the_port_it_goes_out_on() {
        let udp0 = crate::types::port::Name::parse("udp0").unwrap();
        let ax25 = Endpoint::Ax25 {
            port: Some(udp0.clone()),
            dst: id("VK2DOT"),
            via: Vec::new(),
            src: id("N7LEM"),
        };
        assert_eq!((ax25.protocol(), ax25.port()), (Protocol::Ax25, Some(udp0)));
        let served_here =
            Endpoint::Ax25 { port: None, dst: id("VK2DOT"), via: Vec::new(), src: id("N7LEM") };
        assert_eq!((served_here.protocol(), served_here.port()), (Protocol::Ax25, None));
        let netrom = Endpoint::Netrom { dst: id("VK2DOT"), user: id("N7LEM") };
        assert_eq!((netrom.protocol(), netrom.port()), (Protocol::Netrom, None));
        let rose = Endpoint::Rose {
            dst: rose::Address::parse("2043651001").unwrap(),
            user: id("N7LEM"),
            called: None,
        };
        assert_eq!((rose.protocol(), rose.port()), (Protocol::Rose, None));
    }

    const PROTOCOLS: [(Protocol, &str, &str); 7] = [
        (Protocol::Ax25, "AX.25", "AX.25"),
        (Protocol::Netrom, "NET/ROM", "NET/ROM"),
        (Protocol::Rose, "ROSE", "ROSE"),
        (Protocol::Telnet, "Telnet", "telnet"),
        (Protocol::Ssh, "SSH", "ssh"),
        (Protocol::Sftp, "SFTP", "sftp"),
        (Protocol::Http, "HTTP", "http"),
    ];

    #[test]
    fn a_protocol_is_shown_the_way_operators_write_it() {
        for (protocol, shown, _) in PROTOCOLS {
            assert_eq!(protocol.to_string(), shown);
        }
    }

    #[test]
    fn urf_protocol_keeps_its_own_words_and_reads_them_back() {
        for (protocol, _, word) in PROTOCOLS {
            assert_eq!(protocol.env_word(), word);
            assert_eq!(word.parse::<Protocol>(), Ok(protocol));
        }
        assert!("Telnet".parse::<Protocol>().is_err());
        assert!("INP3".parse::<Protocol>().is_err());
    }
}
