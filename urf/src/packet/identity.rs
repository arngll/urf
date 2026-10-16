// SPDX-License-Identifier: ISC

use packet_api::v1;
use v1::route_add_request::Protocol as Add;
use v1::route_remove_request::Protocol as Remove;

use crate::config::Config;
use crate::packet::{Error, Handle};

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    configure: v1::ConfigureRequest,
    routes: Vec<Add>,
}

impl Identity {
    pub fn of(config: &Config) -> Option<Self> {
        let named = config.netrom.is_some()
            || config.rose.is_some()
            || config.arngll.is_some()
            || !config.ports.is_empty();
        named.then(|| Self { configure: configure(config), routes: routes(config) })
    }

    pub fn configure(&self) -> &v1::ConfigureRequest {
        &self.configure
    }

    pub fn routes(&self) -> &[Add] {
        &self.routes
    }

    pub async fn apply(&self, handle: &Handle) -> Result<v1::ConfigureReply, Error> {
        let applied = handle.configure(self.configure.clone()).await?;
        let tables = handle.route_stat().await?;
        for stale in stale(&tables, &self.routes) {
            handle.route_remove(v1::RouteRemoveRequest { protocol: Some(stale) }).await?;
        }
        for route in &self.routes {
            handle.route_add(v1::RouteAddRequest { protocol: Some(route.clone()) }).await?;
        }
        Ok(applied)
    }
}

fn configure(config: &Config) -> v1::ConfigureRequest {
    v1::ConfigureRequest {
        expected_generation: None,
        netrom: config.netrom.as_ref().map(|netrom| v1::netrom::Node {
            callsign: Some(netrom.id.into()),
            alias: config.node_alias().copied().map(Into::into),
        }),
        rose: config.rose.as_ref().map(|rose| v1::rose::Node {
            callsign: Some(rose.callsign.into()),
            addresses: rose.addresses.iter().copied().map(Into::into).collect(),
        }),
        arngll: config.arngll.map(Into::into),
        ports: config
            .ports
            .iter()
            .map(|port| v1::PortIdentity {
                port: port.name.to_string(),
                digipeat: port.digipeat.iter().copied().map(Into::into).collect(),
                callsign: port.callsign.map(Into::into),
            })
            .collect(),
    }
}

fn routes(config: &Config) -> Vec<Add> {
    let netrom = config.netrom.iter().flat_map(|n| &n.routes).map(|r| {
        Add::Netrom(v1::netrom::Route {
            neighbour: Some(r.neighbour.into()),
            port: r.port.to_string(),
            quality: u32::from(r.quality),
            inp3: r.inp3,
        })
    });
    let rose = config.rose.iter().flat_map(|r| &r.routes).map(|r| {
        Add::Rose(v1::rose::Route {
            prefix: Some(r.prefix.into()),
            digits: u32::from(r.digits.get()),
            neighbour: Some(r.neighbour.into()),
            port: r.port.to_string(),
        })
    });
    netrom.chain(rose).collect()
}

fn stale(tables: &v1::RouteStatReply, wanted: &[Add]) -> Vec<Remove> {
    let wanted_netrom = |n: &v1::netrom::Neighbour| {
        wanted
            .iter()
            .any(|w| matches!(w, Add::Netrom(r) if r.neighbour == n.node && r.port == n.port))
    };
    let netrom = tables.neighbours.iter().filter(|n| n.locked && !wanted_netrom(n)).map(|n| {
        Remove::Netrom(v1::netrom::Route {
            neighbour: n.node.clone(),
            port: n.port.clone(),
            quality: n.quality,
            inp3: n.inp3,
        })
    });
    let rose = tables
        .rose
        .iter()
        .filter(|r| !wanted.iter().any(|w| matches!(w, Add::Rose(want) if want == *r)))
        .map(|r| Remove::Rose(r.clone()));
    netrom.chain(rose).collect()
}

#[cfg(test)]
mod tests;
