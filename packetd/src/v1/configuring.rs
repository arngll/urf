// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use packet_api::v0 as v1;
use protocol::rose::route::Mask;
use tonic::Status;
use urf::types::arngll;
use urf::types::netrom::Alias;
use urf::types::netrom::routing::Quality;

use super::wire;
use crate::identity::{Identity, NetromNode, PortIdentity, RoseNode, RoseRoute, StaticRoute};
use crate::port;

pub(super) fn identity(
    request: &v1::ConfigureRequest,
    port_named: impl Fn(&str, &str) -> Result<port::Num, Status>,
) -> Result<Identity, Status> {
    let mut ports = BTreeMap::new();
    for (at, named) in request.ports.iter().enumerate() {
        let port = port_named(&named.port, &format!("ports[{at}].port"))?;
        let callsign = named
            .callsign
            .as_ref()
            .map(|c| wire::station(Some(c), &format!("ports[{at}].callsign")))
            .transpose()?;
        let digipeat = wire::stations(&named.digipeat, &format!("ports[{at}].digipeat"))?;
        if ports.insert(port, PortIdentity { callsign, digipeat }).is_some() {
            return Err(wire::malformed(&format!("ports[{at}].port"), "named twice"));
        }
    }
    Ok(Identity {
        netrom: request.netrom.as_ref().map(netrom_node).transpose()?,
        rose: request.rose.as_ref().map(rose_node).transpose()?,
        arngll: request
            .arngll
            .as_ref()
            .map(|a| {
                arngll::Address::parse(&a.address)
                    .map_err(|e| wire::malformed("arngll", &e.to_string()))
            })
            .transpose()?,
        ports,
    })
}

fn netrom_node(node: &v1::netrom::Node) -> Result<NetromNode, Status> {
    let callsign = wire::station(node.callsign.as_ref(), "netrom.callsign")?;
    let alias = match &node.alias {
        Some(alias) => {
            Alias::try_from(alias).map_err(|e| wire::malformed("netrom.alias", &e.to_string()))?
        }
        None => Alias::BLANK,
    };
    Ok(NetromNode { callsign, alias })
}

fn rose_node(node: &v1::rose::Node) -> Result<RoseNode, Status> {
    let callsign = wire::station(node.callsign.as_ref(), "rose.callsign")?;
    let mut addresses = node
        .addresses
        .iter()
        .enumerate()
        .map(|(at, a)| wire::x121(Some(a), &format!("rose.addresses[{at}]")))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter();
    let address = addresses.next().ok_or_else(|| wire::malformed("rose.addresses", "empty"))?;
    Ok(RoseNode { callsign, address, coverage: addresses.collect() })
}

pub(super) fn request(
    identity: &Identity,
    port_name: impl Fn(port::Num) -> String,
) -> v1::ConfigureRequest {
    v1::ConfigureRequest {
        expected_generation: None,
        netrom: identity.netrom.as_ref().map(|n| v1::netrom::Node {
            callsign: Some(wire::ax25(n.callsign)),
            alias: (!n.alias.is_blank()).then(|| v1::netrom::Alias::from(n.alias)),
        }),
        rose: identity.rose.as_ref().map(|r| v1::rose::Node {
            callsign: Some(wire::ax25(r.callsign)),
            addresses: std::iter::once(r.address)
                .chain(r.coverage.clone())
                .map(wire::rose)
                .collect(),
        }),
        arngll: identity.arngll.map(|h| v1::arngll::Address { address: h.to_string() }),
        ports: identity
            .ports
            .iter()
            .map(|(&port, p)| v1::PortIdentity {
                port: port_name(port),
                digipeat: p.digipeat.iter().copied().map(wire::ax25).collect(),
                callsign: p.callsign.map(wire::ax25),
            })
            .collect(),
    }
}

pub(super) fn netrom_route(
    route: &v1::netrom::Route,
    port_named: impl Fn(&str, &str) -> Result<port::Num, Status>,
) -> Result<StaticRoute, Status> {
    Ok(StaticRoute {
        neighbor: wire::station(route.neighbour.as_ref(), "netrom.neighbour")?,
        port: port_named(&route.port, "netrom.port")?,
        quality: Some(
            u8::try_from(route.quality)
                .ok()
                .and_then(Quality::new)
                .ok_or_else(|| wire::malformed("netrom.quality", "not 1 to 255"))?,
        ),
        inp3: route.inp3,
    })
}

pub(super) fn netrom_via(
    route: &v1::netrom::Route,
    port_named: impl Fn(&str, &str) -> Result<port::Num, Status>,
) -> Result<protocol::netrom::routing::Via<port::Num>, Status> {
    Ok(protocol::netrom::routing::Via {
        id: wire::station(route.neighbour.as_ref(), "netrom.neighbour")?,
        port: port_named(&route.port, "netrom.port")?,
    })
}

pub(super) fn rose_route(
    route: &v1::rose::Route,
    port_named: impl Fn(&str, &str) -> Result<port::Num, Status>,
) -> Result<RoseRoute, Status> {
    Ok(RoseRoute {
        prefix: wire::x121(route.prefix.as_ref(), "rose.prefix")?,
        mask: u8::try_from(route.digits)
            .ok()
            .and_then(Mask::new)
            .ok_or_else(|| wire::malformed("rose.digits", "not 0 to 10"))?,
        neighbor: wire::station(route.neighbour.as_ref(), "rose.neighbour")?,
        port: port_named(&route.port, "rose.port")?,
    })
}

pub(super) fn rose_routes(
    routes: &[RoseRoute],
    port_name: impl Fn(port::Num) -> String,
) -> Vec<v1::rose::Route> {
    routes
        .iter()
        .map(|r| v1::rose::Route {
            prefix: Some(wire::rose(r.prefix)),
            digits: u32::try_from(r.mask.digits()).unwrap_or(10),
            neighbour: Some(wire::ax25(r.neighbor)),
            port: port_name(r.port),
        })
        .collect()
}
