// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use protocol::flexnet::peer::Role;
use protocol::netrom::routing::Via;
use tonic::Status;
use urf::flexnet::Rules;
use urf::netrom::Alias;
use urf::packet::wire::Malformed;
use urf::station;
use urf::{flexnet, netrom, rose};

use crate::identity::{FlexnetNeighbor, FlexnetNode, Identity, NetromNode, PortIdentity, RoseNode};
use crate::port;

pub(crate) fn stated(
    stated: station::wire::Identity,
    port_named: impl Fn(&port::Name, &str) -> Result<port::Num, Status>,
) -> Result<Identity, Status> {
    let mut ports = BTreeMap::new();
    for (at, of) in stated.ports.into_iter().enumerate() {
        let field = format!("identity.ports[{at}].port");
        let port = port_named(&of.port, &field)?;
        let identity = PortIdentity { address: of.address, digipeat: of.digipeat };
        if ports.insert(port, identity).is_some() {
            return Err(Malformed::new(&field, format!("{} is named twice", of.port)).into());
        }
    }
    let flexnet = stated.flexnet.map(|node| flexnet_node(node, port_named)).transpose()?;
    Ok(Identity {
        netrom: stated.netrom.map(|node| NetromNode {
            id: node.id,
            alias: node.alias.unwrap_or(Alias::BLANK),
            addresses: node.addresses,
        }),
        rose: stated.rose.map(|node| RoseNode {
            ax25: node.ax25,
            address: node.address,
            coverage: node.coverage,
            far_ends: node.far_ends,
        }),
        flexnet,
        arngll: stated.arngll,
        ports,
    })
}

fn flexnet_node(
    node: flexnet::wire::Node,
    port_named: impl Fn(&port::Name, &str) -> Result<port::Num, Status>,
) -> Result<FlexnetNode, Status> {
    let neighbors = node.neighbors.into_iter().map(|(id, neighbor)| {
        let port = port_named(&neighbor.port, "identity.flexnet.neighbors.port")?;
        let role = if neighbor.passive { Role::Passive } else { Role::Active };
        let rules = if neighbor.relaxed { Rules::Relaxed } else { Rules::Strict };
        Ok(FlexnetNeighbor { at: Via { id, port }, role, rules })
    });
    Ok(FlexnetNode {
        addresses: node.addresses,
        neighbors: neighbors.collect::<Result<_, Status>>()?,
    })
}

fn flexnet_in_force(
    node: FlexnetNode,
    port_name: impl Fn(port::Num) -> port::Name,
) -> flexnet::wire::Node {
    let FlexnetNode { addresses, neighbors } = node;
    let neighbors = neighbors.into_iter().map(|FlexnetNeighbor { at, role, rules }| {
        let port = port_name(at.port);
        let passive = role == Role::Passive;
        let relaxed = rules == Rules::Relaxed;
        (at.id, flexnet::wire::Neighbor { port, passive, relaxed })
    });
    flexnet::wire::Node { addresses, neighbors: neighbors.collect() }
}

pub(crate) fn in_force(
    identity: Identity,
    port_name: impl Fn(port::Num) -> port::Name,
) -> station::wire::Identity {
    station::wire::Identity {
        netrom: identity.netrom.map(|node| netrom::wire::Node {
            id: node.id,
            alias: (!node.alias.is_blank()).then_some(node.alias),
            addresses: node.addresses,
        }),
        rose: identity.rose.map(|node| rose::wire::Node {
            ax25: node.ax25,
            address: node.address,
            coverage: node.coverage,
            far_ends: node.far_ends,
        }),
        flexnet: identity.flexnet.map(|node| flexnet_in_force(node, &port_name)),
        arngll: identity.arngll,
        ports: identity
            .ports
            .into_iter()
            .map(|(port, of)| station::wire::PortIdentity {
                port: port_name(port),
                digipeat: of.digipeat,
                address: of.address,
            })
            .collect(),
    }
}
