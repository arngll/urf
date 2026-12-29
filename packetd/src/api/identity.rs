// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use tonic::Status;
use urf::netrom::Alias;
use urf::packet::wire::Malformed;
use urf::station;
use urf::{netrom, rose};

use crate::identity::{Identity, NetromNode, PortIdentity, RoseNode};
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
        flexnet: None,
        arngll: stated.arngll,
        ports,
    })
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
