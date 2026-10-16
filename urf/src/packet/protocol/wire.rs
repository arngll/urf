// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use packet_api::v1;

use crate::events::Direction;
use crate::monitor::MonitorFrame;
use crate::packet;
use crate::transport::{self, Address, CircuitId, Endpoint, Protocol};
use crate::types::netrom::{Alias, routing};
use crate::types::{port, station};

pub(super) fn connect(endpoint: &Endpoint) -> packet::Connect {
    match endpoint {
        Endpoint::Ax25 { port, dst, via, src } => packet::Connect::Ax25 {
            destination: *dst,
            source: *src,
            via: via.clone(),
            port: port.clone(),
        },
        Endpoint::Netrom { dst, user } => {
            packet::Connect::Netrom { destination: *dst, user: *user }
        }
        Endpoint::Rose { dst, user, called } => {
            packet::Connect::Rose { destination: *dst, called: *called, user: *user }
        }
    }
}

pub(super) fn info(established: &packet::Established) -> transport::Info {
    let (protocol, remote, local, user, port) = match &established.ends {
        packet::Ends::Ax25 { remote, local, port, .. } => (
            Protocol::Ax25,
            Address::Station(*remote),
            Address::Station(*local),
            None,
            port.clone(),
        ),
        packet::Ends::Netrom { node, user, local } => {
            (Protocol::Netrom, Address::Station(*node), Address::Station(*local), Some(*user), None)
        }
        packet::Ends::Rose { remote, user, local, .. } => {
            (Protocol::Rose, Address::X121(*remote), Address::X121(*local), Some(*user), None)
        }
    };
    transport::Info {
        remote,
        local,
        user,
        authenticated: false,
        local_echo: false,
        protocol,
        port,
        circuit: CircuitId(established.number),
        service: None,
    }
}

pub(super) fn offered(names: Vec<port::Name>) -> BTreeMap<port::Num, transport::Port> {
    names
        .into_iter()
        .enumerate()
        .filter_map(|(at, name)| {
            let num = u16::try_from(at + 1).ok().and_then(port::Num::new)?;
            Some((num, transport::Port { name, num }))
        })
        .collect()
}

pub(super) fn frame(seen: packet::Observed) -> MonitorFrame {
    MonitorFrame {
        port: seen.port,
        direction: if seen.transmitted { Direction::Tx } else { Direction::Rx },
        raw: seen.raw,
        timestamp: seen.at.unwrap_or_else(jiff::Timestamp::now),
    }
}

fn id(address: Option<&v1::ax25::Address>) -> Option<station::Id> {
    station::Id::try_from(address?).map_err(|why| log::warn!("{why}")).ok()
}

fn port_named(name: &str) -> Option<port::Name> {
    port::Name::parse(name).map_err(|why| log::warn!("{why}")).ok()
}

fn quality(value: u32) -> Option<routing::Quality> {
    u8::try_from(value).ok().and_then(routing::Quality::new)
}

fn destination(d: &v1::netrom::Destination) -> Option<routing::Destination> {
    let word = match &d.learned {
        Some(v1::netrom::destination::Learned::Inp3(inp3)) => routing::Word::Inp3 {
            hops: u8::try_from(inp3.hops).unwrap_or(u8::MAX),
            rtt: inp3
                .trip
                .and_then(|trip| std::time::Duration::try_from(trip).ok())
                .unwrap_or_default(),
        },
        Some(v1::netrom::destination::Learned::Nodes(nodes)) => routing::Word::Netrom {
            obsolescence: u8::try_from(nodes.obsolescence).unwrap_or(u8::MAX),
        },
        None => routing::Word::Netrom { obsolescence: 0 },
    };
    Some(routing::Destination {
        station: id(d.node.as_ref())?,
        alias: d.alias.as_ref().and_then(|alias| Alias::new(alias.alias.trim_end())),
        neighbor: id(d.neighbour.as_ref())?,
        quality: quality(d.quality)?,
        word,
        port: port_named(&d.port)?,
    })
}

fn neighbor(n: &v1::netrom::Neighbour) -> Option<routing::Neighbor> {
    Some(routing::Neighbor {
        station: id(n.node.as_ref())?,
        port: port_named(&n.port)?,
        quality: quality(n.quality)?,
        locked: n.locked,
    })
}

pub(super) fn tables(reply: &v1::RouteStatReply) -> routing::Tables {
    routing::Tables {
        destinations: reply.destinations.iter().filter_map(destination).collect(),
        neighbors: reply.neighbours.iter().filter_map(neighbor).collect(),
    }
}

fn opened(at: Option<&prost_types::Timestamp>) -> jiff::Timestamp {
    at.and_then(|at| jiff::Timestamp::new(at.seconds, at.nanos).ok()).unwrap_or_default()
}

fn circuit(c: &v1::CircuitStatus) -> Option<transport::CircuitStatus> {
    use v1::circuit_status::Protocol as P;
    let established = match c.protocol.as_ref()? {
        P::Ax25(ax25) => v1::established::Protocol::Ax25(ax25.clone()),
        P::Netrom(netrom) => v1::established::Protocol::Netrom(netrom.clone()),
        P::Rose(rose) => v1::established::Protocol::Rose(rose.clone()),
    };
    let established = v1::Established { number: c.number, protocol: Some(established) };
    let established = packet::Established::try_from(&established).ok()?;
    let info = info(&established);
    Some(transport::CircuitStatus {
        circuit: CircuitId(c.number),
        protocol: info.protocol,
        remote: info.remote,
        local: info.local,
        user: info.user,
        port: info.port,
        opened: opened(c.opened.as_ref()),
        inbound: c.inbound,
    })
}

fn listener(l: &v1::ListenerStatus) -> Option<transport::ListenerStatus> {
    use v1::listener_status::Protocol as P;
    let (protocol, address, ports) = match l.protocol.as_ref()? {
        P::Ax25(ax25) => (
            Protocol::Ax25,
            ax25.address.as_ref().and_then(|a| id(Some(a))).map(Address::Station),
            ax25.ports.iter().filter_map(|p| port_named(p)).collect(),
        ),
        P::Netrom(netrom) => (
            Protocol::Netrom,
            netrom.address.as_ref().and_then(|a| id(Some(a))).map(Address::Station),
            Vec::new(),
        ),
        P::Rose(rose) => (
            Protocol::Rose,
            rose.address
                .as_ref()
                .and_then(|a| crate::types::rose::Address::try_from(a).ok())
                .map(Address::X121),
            Vec::new(),
        ),
    };
    Some(transport::ListenerStatus {
        protocol,
        address,
        ports,
        backlog: l.backlog,
        pending: l.held,
    })
}

pub(super) fn status(reply: &v1::ObjectsReply) -> transport::Status {
    transport::Status {
        listeners: reply.listeners.iter().filter_map(listener).collect(),
        circuits: reply.circuits.iter().filter_map(circuit).collect(),
    }
}
