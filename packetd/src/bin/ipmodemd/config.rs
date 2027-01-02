// SPDX-License-Identifier: ISC

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use kdl::{KdlDocument, KdlNode, KdlValue};
use urf::kdl::schema::{Args, Kind, Positional, Section, Type, key, kind, values, with};
use urf::kdl::{
    Error, Invalid, argument, arguments, audited, block, integer_of, invalid, kdl_node, kdl_usize,
    listen_address, nodes_named, ranged, shown, string_of,
};
use urf::listen::Listen;
use urf::station::{Callsign, Id};

use super::Framing;
use super::broadcast_line::Broadcast;
use super::peer::{Address, Families, Host};
use super::routes::{Station, pattern};

const DEFAULT_MTU: usize = 500;

const ANYWHERE: &str = "*";

static LISTEN_ADDRESS: [Kind; 2] = [kind("tcp", 2), kind("unix", 1)];

const ROUTE: Args = Args { positional: Positional::AtLeast(4), properties: &["alias", "from"] };

const BROADCAST: Args = Args { positional: Positional::AtLeast(0), properties: &["arngll"] };

static CHANNEL: Section = Section {
    keys: &[with("broadcast", Type::Value, BROADCAST), with("route", Type::Values, ROUTE)],
};

static FILE: Section = Section {
    keys: &[
        key("listen", Type::Addresses(&LISTEN_ADDRESS)),
        key("mtu", Type::Value),
        with("socket", Type::Values, values(5)),
        with("channel", Type::Blocks(&CHANNEL), values(1)),
    ],
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) listen: Listen,
    pub(crate) mtu: usize,
    pub(crate) udp: Vec<Socket>,
    pub(crate) tcp: Vec<Socket>,
    pub(crate) channels: Vec<Channel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Socket {
    pub(crate) name: String,
    pub(crate) bind: Bind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bind {
    Every { port: u16 },
    One(SocketAddr),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Channel {
    pub(crate) name: String,
    pub(crate) broadcast: Broadcast,
    pub(crate) routes: Vec<Route>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) station: Station,
    pub(crate) reach: Reach,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reach {
    Peer(Remote),
    UdpStrangers { socket: usize },
}

/// Where a peer is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Remote {
    /// Datagrams to and from this address.
    Udp {
        socket: usize,
        peer: Address,
    },
    /// This end connects to the address.
    TcpConnect(Address),
    XaxtcpConnect {
        peer: Address,
        alias: Callsign,
        from: Id,
    },
    TcpListen {
        socket: usize,
        framing: Framing,
        caller: Caller,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Caller {
    At(Host),
    Anyone,
}

impl Bind {
    pub(crate) fn families(self) -> Families {
        match self {
            Self::Every { .. } => Families::Both,
            Self::One(SocketAddr::V4(_)) => Families::V4,
            Self::One(SocketAddr::V6(_)) => Families::V6,
        }
    }
}

impl fmt::Display for Bind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Every { port } => write!(f, "*:{port}"),
            Self::One(address) => address.fmt(f),
        }
    }
}

impl fmt::Display for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::At(host) => host.fmt(f),
            Self::Anyone => f.write_str(ANYWHERE),
        }
    }
}

impl Route {
    fn cannot_be_told_from(&self, other: &Self) -> bool {
        self.reach.has_the_address_of(&other.reach)
            && (self.station == other.station || !self.reach.is_udp_peer())
    }
}

impl Reach {
    fn is_udp_peer(&self) -> bool {
        matches!(self, Self::Peer(Remote::Udp { .. }))
    }

    fn is_from_anywhere(&self) -> bool {
        match self {
            Self::Peer(Remote::TcpListen { caller, .. }) => *caller == Caller::Anyone,
            Self::Peer(
                Remote::Udp { .. } | Remote::TcpConnect(_) | Remote::XaxtcpConnect { .. },
            ) => false,
            Self::UdpStrangers { .. } => true,
        }
    }

    fn has_the_address_of(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Peer(Remote::TcpListen { socket, caller, .. }),
                Self::Peer(Remote::TcpListen {
                    socket: other_socket, caller: other_caller, ..
                }),
            ) => socket == other_socket && caller == other_caller,
            (Self::Peer(Remote::TcpConnect(_) | Remote::XaxtcpConnect { .. }), _) => false,
            _ => self == other,
        }
    }
}

impl Config {
    pub(crate) fn parse(input: &str) -> Result<Self, Error> {
        let doc = audited(input, &FILE)?;
        let (udp, tcp) = parse_sockets(&doc)?;
        let mut config = Self {
            listen: parse_listen(&doc)?,
            mtu: kdl_usize(&doc, "mtu")?.unwrap_or(DEFAULT_MTU),
            udp,
            tcp,
            channels: Vec::new(),
        };
        for node in nodes_named(&doc, "channel") {
            let channel = config.parse_channel(node)?;
            config.channels.push(channel);
        }
        if config.channels.is_empty() {
            return Err(Error::Missing("channel".into()));
        }
        config.check_sockets_are_used()?;
        Ok(config)
    }

    pub(crate) fn summary(&self) -> Vec<String> {
        let mut out = vec![format!("listen: {}", self.listen), format!("mtu: {}", self.mtu)];
        out.extend(self.udp.iter().map(|s| format!("socket {}: udp {}", s.name, s.bind)));
        out.extend(self.tcp.iter().map(|s| format!("socket {}: tcp {}", s.name, s.bind)));
        for channel in &self.channels {
            let Broadcast { names, arngll } = &channel.broadcast;
            if !names.is_empty() || *arngll {
                let mut words: Vec<String> =
                    names.iter().map(|name| Station::Named(*name).to_string()).collect();
                if *arngll {
                    words.push("arngll=#true".to_owned());
                }
                out.push(format!("channel {} broadcast: {}", channel.name, words.join(" ")));
            }
            out.extend(channel.routes.iter().map(|route| {
                let reach = self.described(&route.reach);
                format!("channel {} route {}: {reach}", channel.name, route.station)
            }));
        }
        out
    }

    fn described(&self, reach: &Reach) -> String {
        match reach {
            Reach::Peer(Remote::Udp { socket, peer }) => {
                format!("udp to {peer} from {}", self.udp[*socket].name)
            }
            Reach::UdpStrangers { socket } => {
                format!("udp to and from anyone on {}", self.udp[*socket].name)
            }
            Reach::Peer(Remote::TcpConnect(peer)) => format!("tcp connect to {peer}"),
            Reach::Peer(Remote::XaxtcpConnect { peer, alias, from }) => {
                format!("xaxtcp connect to {alias} at {peer} from {from}")
            }
            Reach::Peer(Remote::TcpListen { socket, framing, caller }) => {
                let caller = match caller {
                    Caller::At(host) => host.to_string(),
                    Caller::Anyone => "anyone".to_owned(),
                };
                format!("{} listen on {} for {caller}", framing.name(), self.tcp[*socket].name)
            }
        }
    }

    fn parse_channel(&self, node: &KdlNode) -> Result<Channel, Error> {
        let name = argument(node, "channel")?;
        if self.channels.iter().any(|channel| channel.name == name) {
            return Err(invalid("channel", name, "duplicate channel name").into());
        }
        let label = format!("channel \"{name}\"");
        let children = block(node, &label)?;
        let broadcast = parse_broadcast(children).map_err(|e| e.under(&label))?;
        let mut channel = Channel { name, broadcast, routes: Vec::new() };
        for node in nodes_named(children, "route") {
            let route = self.parse_route(node, &channel).map_err(|e| e.under(&label))?;
            channel.routes.push(route);
        }
        if channel.routes.is_empty() {
            return Err(Error::Missing(format!("{label} route")));
        }
        Ok(channel)
    }

    fn parse_route(&self, node: &KdlNode, channel: &Channel) -> Result<Route, Invalid> {
        let name = argument(node, "route")?;
        let station =
            name.parse::<Station>().map_err(|e| invalid("route", &name, e.to_string()))?;
        if channel.routes.iter().any(|route| route.station == station) {
            return Err(invalid("route", name, "duplicate route name"));
        }
        let label = format!("route \"{name}\"");
        let words: Vec<&KdlValue> = arguments(node).skip(1).collect();
        let reach = self.parse_reach(&label, node, &words)?;
        if !matches!(reach, Reach::Peer(Remote::XaxtcpConnect { .. })) {
            check_has_no_properties(node).map_err(|e| e.under(&label))?;
        }
        if reach.is_from_anywhere() && station != Station::Any {
            let reason = "a route whose host is \"*\" has no station to name, so its name is \"*\"";
            return Err(invalid("route", name, reason));
        }
        let route = Route { station, reach };
        self.check_address_is_free(&route, channel).map_err(|e| e.under(&label))?;
        Ok(route)
    }

    fn parse_reach(
        &self,
        label: &str,
        node: &KdlNode,
        words: &[&KdlValue],
    ) -> Result<Reach, Invalid> {
        let keywords = [0, 1].map(|at| words.get(at).and_then(|word| word.as_string()));
        let reach = match keywords {
            [Some("udp"), _] => self.parse_udp(&words[1..]),
            [Some("tcp"), Some("connect")] => parse_peer("tcp connect", &words[2..])
                .map(|peer| Reach::Peer(Remote::TcpConnect(peer))),
            [Some("xaxtcp"), Some("connect")] => parse_xaxtcp_connect(node, &words[2..]),
            [Some("tcp"), Some("listen")] => self.parse_listener(Framing::Trailer, &words[2..]),
            [Some("kiss"), Some("listen")] => self.parse_listener(Framing::Kiss, &words[2..]),
            _ => {
                let given = words.first().map(|word| shown(word)).unwrap_or_default();
                let reason = "expected udp, tcp connect, tcp listen, kiss listen or xaxtcp connect";
                return Err(invalid(label, given, reason));
            }
        };
        reach.map_err(|e| e.under(label))
    }

    fn parse_udp(&self, words: &[&KdlValue]) -> Result<Reach, Invalid> {
        let (socket, host, port) = match *words {
            [socket, host] if host.as_string() == Some(ANYWHERE) => {
                let socket = socket_named(&self.udp, "UDP", "udp", socket)?;
                return Ok(Reach::UdpStrangers { socket });
            }
            [_, host, port] if host.as_string() == Some(ANYWHERE) => {
                let reason = "a route whose host is \"*\" has no port number";
                return Err(invalid("udp", shown(port), reason));
            }
            [socket, host, port] => (socket, host, port),
            _ => {
                return Err(invalid("udp", "", "expected a socket, a host and a port number"));
            }
        };
        let socket = socket_named(&self.udp, "UDP", "udp", socket)?;
        let host = parse_host("udp", host)?;
        self.udp[socket].check_reaches("udp", &host)?;
        let peer = Address::new(host, parse_port("udp", port)?);
        Ok(Reach::Peer(Remote::Udp { socket, peer }))
    }

    fn parse_listener(&self, framing: Framing, words: &[&KdlValue]) -> Result<Reach, Invalid> {
        let key = format!("{} listen", framing.name());
        let &[socket, host] = words else {
            return Err(invalid(&key, "", "expected a socket and a host"));
        };
        let socket = socket_named(&self.tcp, "TCP", &key, socket)?;
        if host.as_string() == Some(ANYWHERE) {
            let caller = Caller::Anyone;
            return Ok(Reach::Peer(Remote::TcpListen { socket, framing, caller }));
        }
        let host = parse_host(&key, host)?;
        self.tcp[socket].check_reaches(&key, &host)?;
        Ok(Reach::Peer(Remote::TcpListen { socket, framing, caller: Caller::At(host) }))
    }

    fn check_address_is_free(&self, route: &Route, channel: &Channel) -> Result<(), Invalid> {
        let reach = &route.reach;
        let (socket, host) = match reach {
            Reach::Peer(Remote::Udp { socket, peer }) => {
                (&self.udp[*socket].name, peer.to_string())
            }
            Reach::UdpStrangers { socket } => (&self.udp[*socket].name, ANYWHERE.to_owned()),
            Reach::Peer(Remote::TcpListen { socket, caller, .. }) => {
                (&self.tcp[*socket].name, caller.to_string())
            }
            Reach::Peer(Remote::TcpConnect(_) | Remote::XaxtcpConnect { .. }) => return Ok(()),
        };
        for other in &self.channels {
            if other.routes.iter().any(|known| known.cannot_be_told_from(route)) {
                let mut reason = format!("already on channel \"{}\" from this socket", other.name);
                if reach.is_udp_peer() {
                    reason.push_str(" under the same name");
                }
                return Err(invalid(&format!("socket \"{socket}\""), host, reason));
            }
        }
        let mut here = channel.routes.iter().map(|route| &route.reach);
        if here.any(|other| other.has_the_address_of(reach) && other != reach) {
            let reason = "another route of the channel has it with the other of tcp and kiss";
            return Err(invalid(&format!("socket \"{socket}\""), host, reason));
        }
        Ok(())
    }

    fn check_sockets_are_used(&self) -> Result<(), Invalid> {
        let reaches = || self.channels.iter().flat_map(|c| &c.routes).map(|route| &route.reach);
        let udp_used = |at: usize| {
            reaches().any(|reach| match reach {
                Reach::Peer(Remote::Udp { socket, .. }) | Reach::UdpStrangers { socket } => {
                    *socket == at
                }
                Reach::Peer(
                    Remote::TcpConnect(_) | Remote::XaxtcpConnect { .. } | Remote::TcpListen { .. },
                ) => false,
            })
        };
        let tcp_used = |at: usize| {
            reaches().any(|reach| match reach {
                Reach::Peer(Remote::TcpListen { socket, .. }) => *socket == at,
                Reach::Peer(
                    Remote::Udp { .. } | Remote::TcpConnect(_) | Remote::XaxtcpConnect { .. },
                )
                | Reach::UdpStrangers { .. } => false,
            })
        };
        let unused_udp = self.udp.iter().enumerate().find(|(at, _)| !udp_used(*at));
        let unused_tcp = self.tcp.iter().enumerate().find(|(at, _)| !tcp_used(*at));
        match unused_udp.or(unused_tcp) {
            Some((_, socket)) => Err(invalid("socket", &socket.name, "no route uses it")),
            None => Ok(()),
        }
    }
}

impl Socket {
    fn check_reaches(&self, key: &str, host: &Host) -> Result<(), Invalid> {
        match host {
            Host::Ip(ip) if !self.bind.families().have(*ip) => {
                let family = if ip.is_ipv4() { "IPv4" } else { "IPv6" };
                let reason = format!("socket \"{}\" has no {family} address", self.name);
                Err(invalid(key, ip, reason))
            }
            Host::Ip(_) | Host::Name(_) => Ok(()),
        }
    }
}

fn parse_listen(doc: &KdlDocument) -> Result<Listen, Error> {
    let mut listens = nodes_named(doc, "listen");
    let node = listens.next().ok_or_else(|| Error::Missing("listen".into()))?;
    if let Some(second) = listens.next() {
        let given = second.get(0).map(shown).unwrap_or_default();
        return Err(invalid("listen", given, "the modem interface is served in one place").into());
    }
    Ok(listen_address(node, "listen")?)
}

fn parse_sockets(doc: &KdlDocument) -> Result<(Vec<Socket>, Vec<Socket>), Invalid> {
    let mut udp: Vec<Socket> = Vec::new();
    let mut tcp: Vec<Socket> = Vec::new();
    for node in nodes_named(doc, "socket") {
        let name = argument(node, "socket")?;
        if udp.iter().chain(&tcp).any(|socket| socket.name == name) {
            return Err(invalid("socket", name, "duplicate socket name"));
        }
        let label = format!("socket \"{name}\"");
        let words: Vec<&KdlValue> = arguments(node).skip(1).collect();
        let &[verb, transport, host, port] = words.as_slice() else {
            return Err(invalid(&label, "", "expected bind, udp or tcp, a host and a port number"));
        };
        if verb.as_string() != Some("bind") {
            return Err(invalid(&label, shown(verb), "expected bind"));
        }
        let (sockets, key) = match transport.as_string() {
            Some("udp") => (&mut udp, format!("{label} bind udp")),
            Some("tcp") => (&mut tcp, format!("{label} bind tcp")),
            _ => {
                let key = format!("{label} bind");
                return Err(invalid(&key, shown(transport), "expected udp or tcp"));
            }
        };
        let bind = parse_bind(&key, host, port)?;
        if let Some(other) = sockets.iter().find(|socket| socket.bind == bind) {
            return Err(invalid(&key, bind, format!("already socket \"{}\"", other.name)));
        }
        sockets.push(Socket { name, bind });
    }
    Ok((udp, tcp))
}

fn parse_bind(key: &str, host: &KdlValue, port: &KdlValue) -> Result<Bind, Invalid> {
    let host = string_of(key, host)?;
    let port = ranged(key, integer_of(key, port)?, 0, u16::MAX.into())?;
    if host == ANYWHERE {
        return Ok(Bind::Every { port });
    }
    let ip: IpAddr = host.parse().map_err(|_| invalid(key, host, "expected an IP address or *"))?;
    Ok(Bind::One(SocketAddr::new(ip, port)))
}

fn parse_broadcast(channel: &KdlDocument) -> Result<Broadcast, Invalid> {
    let Some(node) = kdl_node(channel, "broadcast") else { return Ok(Broadcast::default()) };
    let names = arguments(node)
        .map(|name| {
            let name = string_of("broadcast", name)?;
            pattern(&name).map_err(|e| invalid("broadcast", &name, e.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let arngll = match node.get("arngll") {
        None => false,
        Some(KdlValue::Bool(allowed)) => *allowed,
        Some(other) => {
            return Err(invalid("broadcast arngll", shown(other), "expected #true or #false"));
        }
    };
    if names.is_empty() && !arngll {
        return Err(invalid("broadcast", "", "expected a destination or arngll=#true"));
    }
    Ok(Broadcast { names, arngll })
}

fn parse_peer(key: &str, words: &[&KdlValue]) -> Result<Address, Invalid> {
    let &[host, port] = words else {
        return Err(invalid(key, "", "expected a host and a port number"));
    };
    Ok(Address::new(parse_host(key, host)?, parse_port(key, port)?))
}

fn parse_xaxtcp_connect(node: &KdlNode, words: &[&KdlValue]) -> Result<Reach, Invalid> {
    let peer = parse_peer("xaxtcp connect", words)?;
    let alias = parse_property(
        node,
        "alias",
        "expected the server's alias, one to six letters and digits",
    )?;
    let from = parse_property(node, "from", "expected this station's address, such as KZ2X-10")?;
    Ok(Reach::Peer(Remote::XaxtcpConnect { peer, alias, from }))
}

fn parse_property<T: FromStr>(node: &KdlNode, name: &str, expected: &str) -> Result<T, Invalid> {
    let key = format!("xaxtcp connect {name}");
    let value = node.get(name).ok_or_else(|| invalid(&key, "", expected))?;
    let text = string_of(&key, value)?;
    text.parse().map_err(|_| invalid(&key, &text, expected))
}

fn check_has_no_properties(node: &KdlNode) -> Result<(), Invalid> {
    for entry in node.entries() {
        if let Some(name) = entry.name() {
            let reason = "only an xaxtcp route takes it";
            return Err(invalid(name.value(), shown(entry.value()), reason));
        }
    }
    Ok(())
}

fn parse_host(key: &str, value: &KdlValue) -> Result<Host, Invalid> {
    let host = string_of(key, value)?;
    host.parse::<Host>().map_err(|e| invalid(key, &host, e.to_string()))
}

fn parse_port(key: &str, value: &KdlValue) -> Result<u16, Invalid> {
    ranged(key, integer_of(key, value)?, 1, u16::MAX.into())
}

fn socket_named(
    sockets: &[Socket],
    kind: &str,
    key: &str,
    value: &KdlValue,
) -> Result<usize, Invalid> {
    let name = string_of(key, value)?;
    sockets
        .iter()
        .position(|socket| socket.name == name)
        .ok_or_else(|| invalid(key, name, format!("no {kind} socket has this name")))
}

#[cfg(test)]
#[path = "config/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "config/properties.rs"]
mod properties;
