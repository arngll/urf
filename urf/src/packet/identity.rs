// SPDX-License-Identifier: ISC

pub(crate) mod parse;

use packet_api::v1;
use v1::route_add_request::Protocol as Add;
use v1::route_remove_request::Protocol as Remove;

#[cfg(feature = "full")]
use crate::config::Config;
use crate::packet::{Error, Handle};
use crate::types::netrom::Alias;
use crate::types::{arngll, port, rose, station};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetromRoute {
    pub neighbour: station::Id,
    pub port: port::Name,
    pub quality: u8,
    pub inp3: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rose {
    pub callsign: station::Id,
    pub addresses: Vec<rose::Address>,
    pub routes: Vec<RoseRoute>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoseDigits(u8);

impl RoseDigits {
    pub const fn new(digits: u8) -> Option<Self> {
        if digits <= 10 { Some(Self(digits)) } else { None }
    }

    pub const fn get(self) -> u8 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoseRoute {
    pub prefix: rose::Address,
    pub digits: RoseDigits,
    pub neighbour: station::Id,
    pub port: port::Name,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub name: port::Name,
    pub callsign: Option<station::Id>,
    pub digipeat: Vec<station::Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("missing required parameter: {0}")]
    Missing(String),
    #[error("invalid value for {}: '{}' ({})", .0.key, .0.value, .0.reason)]
    Invalid(crate::kdl::Invalid),
}

impl From<crate::kdl::Invalid> for Refused {
    fn from(invalid: crate::kdl::Invalid) -> Self {
        Self::Invalid(invalid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    #[error("not KDL: {0}")]
    Kdl(String),
    #[error(transparent)]
    Schema(#[from] crate::kdl::schema::Mismatches),
    #[error(transparent)]
    Refused(#[from] Refused),
}

#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub packetd: Option<String>,
    pub identity: Identity,
}

impl File {
    pub fn parse(text: &str) -> Result<Self, FileError> {
        parse::file(text)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    configure: v1::ConfigureRequest,
    routes: Vec<Add>,
}

impl Identity {
    #[cfg(feature = "full")]
    pub fn of(config: &Config) -> Option<Self> {
        let named = config.netrom.is_some()
            || config.rose.is_some()
            || config.arngll.is_some()
            || !config.ports.is_empty();
        let netrom = config.netrom.as_ref();
        named.then(|| {
            Self::new(
                netrom.map(|netrom| node(netrom.id, config.node_alias().copied())),
                netrom.map_or(&[], |netrom| &netrom.routes),
                config.rose.as_ref(),
                config.arngll,
                &config.ports,
            )
        })
    }

    fn new(
        node: Option<v1::netrom::Node>,
        netrom: &[NetromRoute],
        rose: Option<&Rose>,
        arngll: Option<arngll::Address>,
        ports: &[Port],
    ) -> Self {
        Self { configure: configure(node, rose, arngll, ports), routes: routes(netrom, rose) }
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

fn node(callsign: station::Id, alias: Option<Alias>) -> v1::netrom::Node {
    v1::netrom::Node { callsign: Some(callsign.into()), alias: alias.map(Into::into) }
}

fn configure(
    node: Option<v1::netrom::Node>,
    rose: Option<&Rose>,
    arngll: Option<arngll::Address>,
    ports: &[Port],
) -> v1::ConfigureRequest {
    v1::ConfigureRequest {
        expected_generation: None,
        netrom: node,
        rose: rose.map(|rose| v1::rose::Node {
            callsign: Some(rose.callsign.into()),
            addresses: rose.addresses.iter().copied().map(Into::into).collect(),
        }),
        arngll: arngll.map(Into::into),
        ports: ports
            .iter()
            .map(|port| v1::PortIdentity {
                port: port.name.to_string(),
                digipeat: port.digipeat.iter().copied().map(Into::into).collect(),
                callsign: port.callsign.map(Into::into),
            })
            .collect(),
    }
}

fn routes(netrom: &[NetromRoute], rose: Option<&Rose>) -> Vec<Add> {
    let netrom = netrom.iter().map(|r| {
        Add::Netrom(v1::netrom::Route {
            neighbour: Some(r.neighbour.into()),
            port: r.port.to_string(),
            quality: u32::from(r.quality),
            inp3: r.inp3,
        })
    });
    let rose = rose.iter().flat_map(|r| &r.routes).map(|r| {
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
