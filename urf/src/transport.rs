// SPDX-License-Identifier: ISC

//! The interface between the station and packetd for placing calls.
//!
//! Design: [extraction](/docs/Archive/extraction.md)
//!
//! The station does not handle frames.  Everything below the session layer
//! (AX.25 links, NET/ROM circuits, digipeating, timers) is in packetd, on
//! the far side of this interface.  The bytes of each connection flow
//! through [`crate::circuit::Circuit`].

pub mod target;

use std::collections::{BTreeMap, BTreeSet};

use crate::port;
use crate::rose;
use crate::station;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub called: Called,
    /// For AX.25, the address the call is placed from: the source address in
    /// the frames, which is the node's callsign, or a service's own.  For
    /// NET/ROM, the operator the circuit is opened for.  NET/ROM delivers it
    /// to the far end, so the answering node knows who is calling.  For ROSE,
    /// the operator the call is placed for.
    pub src: station::Id,
}

/// An outbound call: where it goes, and over which protocol.
///
/// Each protocol needs different things, so each has its own variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Called {
    /// A connected-mode AX.25 link on one port, optionally digipeated.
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
    },
    /// A NET/ROM circuit.  packetd routes it, by NET/ROM or INP3, so no
    /// port is named.
    Netrom {
        /// The node being called.
        dst: station::Id,
    },
    /// A ROSE virtual call, addressed by X.121 number.
    Rose {
        /// The number being called.
        dst: rose::Address,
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

    pub fn is_over_the_air(self) -> bool {
        match self {
            Self::Ax25 | Self::Netrom | Self::Rose => true,
            Self::Telnet | Self::Ssh | Self::Sftp | Self::Http => false,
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

impl Address {
    pub(crate) fn station(&self) -> Option<station::Id> {
        match self {
            Self::Station(id) => Some(*id),
            Self::X121(_) | Self::Socket(_) => None,
        }
    }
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
        if let Ok(number) = text.parse::<rose::Address>() {
            return Ok(Self::X121(number));
        }
        text.parse::<station::Id>().map(Self::Station).map_err(|_| NotAnAddress(text.to_owned()))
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
    pub held: BTreeSet<station::Id>,
}

impl CircuitStatus {
    fn stations(&self) -> impl Iterator<Item = station::Id> {
        [self.local.station(), self.remote.station(), self.user].into_iter().flatten()
    }
}

impl Status {
    pub fn in_use(&self) -> BTreeSet<station::Id> {
        let at_circuits = self.circuits.iter().flat_map(CircuitStatus::stations);
        at_circuits.chain(self.held.iter().copied()).collect()
    }
}

impl Called {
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
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.called, f)
    }
}

impl std::fmt::Display for Called {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ax25 { port, dst, via } => {
                write!(f, "{dst}")?;
                // A call to an address this station answers at names no port,
                // because packetd serves it here.
                if let Some(port) = port {
                    write!(f, " on port {port}")?;
                }
                if !via.is_empty() {
                    let path: Vec<String> = via.iter().map(ToString::to_string).collect();
                    write!(f, " via {}", path.join(", "))?;
                }
                Ok(())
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

pub fn in_order(names: impl IntoIterator<Item = port::Name>) -> BTreeMap<port::Num, Port> {
    names
        .into_iter()
        .enumerate()
        .filter_map(|(at, name)| {
            let num = u16::try_from(at + 1).ok().and_then(port::Num::new)?;
            Some((num, Port { name, num }))
        })
        .collect()
}

pub fn named(ports: &BTreeMap<port::Num, Port>, num: port::Num) -> Option<&port::Name> {
    ports.get(&num).map(|port| &port.name)
}

pub fn matching<'a>(
    ports: &'a BTreeMap<port::Num, Port>,
    typed: &port::Name,
) -> Option<&'a port::Name> {
    let names = || ports.values().map(|port| &port.name);
    let exact = names().find(|name| *name == typed);
    exact.or_else(|| names().find(|name| name.eq_ignore_ascii_case(typed)))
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
        return Ok(Endpoint { called: Called::Netrom { dst: *remote }, src: *local });
    };
    let name = named(ports, num).ok_or(NoSuchPort(num))?.to_owned();
    let called = Called::Ax25 { port: Some(name), dst: *remote, via: Vec::new() };
    Ok(Endpoint { called, src: *local })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        s.parse().unwrap()
    }

    fn udp0() -> port::Name {
        "udp0".parse().unwrap()
    }

    fn number() -> rose::Address {
        "2043651001".parse::<rose::Address>().unwrap()
    }

    #[test]
    fn an_x121_number_is_read_with_or_without_hyphens() {
        for text in ["2043651001", "2043-651001"] {
            assert_eq!(text.parse::<Address>(), Ok(Address::X121(number())), "{text}");
        }
    }

    #[test]
    fn ports_are_numbered_from_one_in_the_order_packetd_offers_them() {
        let vhf = "vhf".parse::<port::Name>().unwrap();
        let ports = in_order([vhf.clone(), udp0()]);
        let (one, two) = (port::Num::new(1).unwrap(), port::Num::new(2).unwrap());
        assert_eq!(
            ports,
            BTreeMap::from([
                (one, Port { name: vhf, num: one }),
                (two, Port { name: udp0(), num: two }),
            ])
        );
    }

    #[test]
    fn a_call_reads_back_as_the_operator_dialled_it() {
        assert_eq!(
            Endpoint {
                called: Called::Ax25 { port: Some(udp0()), dst: id("VK2DOT"), via: Vec::new() },
                src: id("N7LEM"),
            }
            .to_string(),
            "VK2DOT on port udp0"
        );
        assert_eq!(
            Endpoint {
                called: Called::Ax25 {
                    port: Some(udp0()),
                    dst: id("VK2DOT"),
                    via: vec![id("N1CALL"), id("N2CALL")],
                },
                src: id("N7LEM"),
            }
            .to_string(),
            "VK2DOT on port udp0 via N1CALL, N2CALL"
        );
        assert_eq!(
            Endpoint { called: Called::Netrom { dst: id("VK2DOT") }, src: id("N7LEM") }.to_string(),
            "VK2DOT"
        );
        assert_eq!(
            Endpoint { called: Called::Rose { dst: number(), called: None }, src: id("N7LEM") }
                .to_string(),
            "2043651001"
        );
        assert_eq!(
            Endpoint {
                called: Called::Rose { dst: number(), called: Some(id("VK2DOT-9")) },
                src: id("N7LEM"),
            }
            .to_string(),
            "VK2DOT-9 at 2043651001"
        );
    }

    #[test]
    fn an_endpoint_names_the_station_called_and_both_read_the_same() {
        let (vk2dot, n7lem, via) = (id("VK2DOT"), id("N7LEM"), vec![id("N1CALL"), id("N2CALL")]);
        for (endpoint, called, shown) in [
            (
                Endpoint {
                    called: Called::Ax25 { port: Some(udp0()), dst: vk2dot, via: via.clone() },
                    src: n7lem,
                },
                Called::Ax25 { port: Some(udp0()), dst: vk2dot, via },
                "VK2DOT on port udp0 via N1CALL, N2CALL",
            ),
            (
                Endpoint { called: Called::Netrom { dst: vk2dot }, src: n7lem },
                Called::Netrom { dst: vk2dot },
                "VK2DOT",
            ),
            (
                Endpoint {
                    called: Called::Rose { dst: number(), called: Some(vk2dot) },
                    src: n7lem,
                },
                Called::Rose { dst: number(), called: Some(vk2dot) },
                "VK2DOT at 2043651001",
            ),
        ] {
            assert_eq!(endpoint.called, called);
            assert_eq!(called.to_string(), shown);
            assert_eq!(endpoint.to_string(), shown);
        }
    }

    #[test]
    fn an_ax25_call_that_names_no_port_reads_as_the_station_alone() {
        let called = Called::Ax25 { port: None, dst: id("VK2DOT"), via: Vec::new() };
        assert_eq!(called.to_string(), "VK2DOT");
        assert_eq!(Endpoint { called, src: id("N7LEM") }.to_string(), "VK2DOT");
    }

    #[test]
    fn an_ax25_call_that_names_no_port_reads_with_its_digipeaters() {
        let via = vec![id("N1CALL"), id("N2CALL")];
        let called = Called::Ax25 { port: None, dst: id("VK2DOT"), via };
        assert_eq!(called.to_string(), "VK2DOT via N1CALL, N2CALL");
    }

    #[test]
    fn an_endpoint_is_what_is_called_and_the_source_of_the_call() {
        let ax25 = Endpoint {
            called: Called::Ax25 { port: Some(udp0()), dst: id("VK2DOT"), via: vec![id("N1CALL")] },
            src: id("N7LEM"),
        };
        assert_eq!(
            ax25.called,
            Called::Ax25 { port: Some(udp0()), dst: id("VK2DOT"), via: vec![id("N1CALL")] }
        );
        assert_eq!(ax25.src, id("N7LEM"));

        let netrom = Endpoint { called: Called::Netrom { dst: id("VK2DOT") }, src: id("N7LEM") };
        assert_eq!(netrom.called, Called::Netrom { dst: id("VK2DOT") });
        assert_eq!(netrom.src, id("N7LEM"));

        let rose = Endpoint {
            called: Called::Rose { dst: number(), called: Some(id("VK2DOT")) },
            src: id("N7LEM"),
        };
        assert_eq!(rose.called, Called::Rose { dst: number(), called: Some(id("VK2DOT")) });
        assert_eq!(rose.src, id("N7LEM"));
    }

    #[test]
    fn a_call_placed_by_port_number_goes_over_ax25_and_one_without_a_port_over_netrom() {
        let num = port::Num::new(3).unwrap();
        let ports = BTreeMap::from([(num, Port { name: udp0(), num })]);
        let (local, remote) = (id("N7LEM"), id("VK2DOT"));
        assert_eq!(
            endpoint_for(&ports, Some(num), &local, &remote),
            Ok(Endpoint {
                called: Called::Ax25 { port: Some(udp0()), dst: remote, via: vec![] },
                src: local,
            })
        );
        assert_eq!(
            endpoint_for(&ports, None, &local, &remote),
            Ok(Endpoint { called: Called::Netrom { dst: remote }, src: local })
        );
        let absent = port::Num::new(4).unwrap();
        assert_eq!(endpoint_for(&ports, Some(absent), &local, &remote), Err(NoSuchPort(absent)));
    }

    fn ports_called(names: &[&str]) -> BTreeMap<port::Num, Port> {
        (1..)
            .zip(names)
            .map(|(num, name)| {
                let num = port::Num::new(num).unwrap();
                (num, Port { name: name.parse().unwrap(), num })
            })
            .collect()
    }

    #[test]
    fn a_port_is_found_by_its_name_in_either_case() {
        let ports = ports_called(&["vhf0", "udp0", "HF"]);
        let udp0 = udp0();
        assert_eq!(matching(&ports, &udp0), Some(&udp0));
        assert_eq!(matching(&ports, &"UDP0".parse().unwrap()), Some(&udp0));
        assert_eq!(matching(&ports, &"hf".parse().unwrap()), Some(&"HF".parse().unwrap()));
        assert_eq!(matching(&ports, &"nope".parse().unwrap()), None);
    }

    #[test]
    fn a_port_with_exactly_the_name_given_is_found_before_one_in_another_case() {
        let ports = ports_called(&["VHF", "vhf"]);
        for name in ["VHF", "vhf"] {
            let name = name.parse().unwrap();
            assert_eq!(matching(&ports, &name), Some(&name));
        }
        assert_eq!(matching(&ports, &"Vhf".parse().unwrap()), Some(&"VHF".parse().unwrap()));
    }

    #[test]
    fn an_endpoint_names_its_protocol_and_the_port_it_goes_out_on() {
        let ax25 = Called::Ax25 { port: Some(udp0()), dst: id("VK2DOT"), via: Vec::new() };
        assert_eq!((ax25.protocol(), ax25.port()), (Protocol::Ax25, Some(udp0())));
        let served_here = Called::Ax25 { port: None, dst: id("VK2DOT"), via: Vec::new() };
        assert_eq!((served_here.protocol(), served_here.port()), (Protocol::Ax25, None));
        let netrom = Called::Netrom { dst: id("VK2DOT") };
        assert_eq!((netrom.protocol(), netrom.port()), (Protocol::Netrom, None));
        let rose = Called::Rose { dst: number(), called: None };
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
    fn a_caller_is_over_the_air_by_ax25_netrom_or_rose_and_by_nothing_else() {
        let over_the_air: Vec<Protocol> = PROTOCOLS
            .into_iter()
            .map(|(protocol, ..)| protocol)
            .filter(|protocol| protocol.is_over_the_air())
            .collect();
        assert_eq!(over_the_air, [Protocol::Ax25, Protocol::Netrom, Protocol::Rose]);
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
