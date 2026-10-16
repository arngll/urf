// SPDX-License-Identifier: ISC

use packet_api::v1;
use urf::types::netrom::Alias;
use urf::types::{arngll, port, rose, station};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Refused {
    #[error("not KDL: {0}")]
    Kdl(String),
    #[error("{0} is not a block packetctl knows")]
    Unknown(String),
    #[error("{block}: {field} is missing")]
    Missing { block: String, field: &'static str },
    #[error("{block}: {field} {value:?} is not one")]
    Invalid { block: String, field: &'static str, value: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Netrom {
    callsign: station::Id,
    alias: Option<Alias>,
    routes: Vec<NetromRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NetromRoute {
    neighbour: station::Id,
    port: port::Name,
    quality: u8,
    inp3: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Rose {
    callsign: station::Id,
    addresses: Vec<rose::Address>,
    routes: Vec<RoseRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RoseRoute {
    prefix: rose::Address,
    mask: Mask,
    neighbour: station::Id,
    port: port::Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mask(u8);

impl Mask {
    fn new(digits: u8) -> Option<Self> {
        (digits <= 10).then_some(Self(digits))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Port {
    name: port::Name,
    callsign: Option<station::Id>,
    digipeat: Vec<station::Id>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct File {
    pub(crate) packetd: Option<String>,
    netrom: Option<Netrom>,
    rose: Option<Rose>,
    arngll: Option<arngll::Address>,
    ports: Vec<Port>,
}

impl File {
    pub(crate) fn parse(text: &str) -> Result<Self, Refused> {
        let doc: kdl::KdlDocument = text.parse().map_err(|e| Refused::Kdl(format!("{e}")))?;
        let mut file = Self::default();
        for node in doc.nodes() {
            let name = node.name().value();
            match name {
                "packetd" => file.packetd = Some(text_of(node, "packetd", "address")?.to_owned()),
                "netrom" => file.netrom = Some(netrom(node)?),
                "rose" => file.rose = Some(rose_node(node)?),
                "arngll" => file.arngll = Some(ham(node)?),
                "port" => file.ports.push(port_node(node)?),
                other => return Err(Refused::Unknown(other.to_owned())),
            }
        }
        Ok(file)
    }

    pub(crate) fn identity(&self) -> v1::ConfigureRequest {
        v1::ConfigureRequest {
            expected_generation: None,
            netrom: self.netrom.as_ref().map(|n| v1::netrom::Node {
                callsign: Some(n.callsign.into()),
                alias: n.alias.map(Into::into),
            }),
            rose: self.rose.as_ref().map(|r| v1::rose::Node {
                callsign: Some(r.callsign.into()),
                addresses: r.addresses.iter().copied().map(Into::into).collect(),
            }),
            arngll: self.arngll.map(Into::into),
            ports: self
                .ports
                .iter()
                .map(|p| v1::PortIdentity {
                    port: p.name.to_string(),
                    digipeat: p.digipeat.iter().copied().map(Into::into).collect(),
                    callsign: p.callsign.map(Into::into),
                })
                .collect(),
        }
    }

    pub(crate) fn routes(&self) -> Vec<v1::route_add_request::Protocol> {
        let netrom = self.netrom.iter().flat_map(|n| &n.routes).map(|r| {
            v1::route_add_request::Protocol::Netrom(v1::netrom::Route {
                neighbour: Some(r.neighbour.into()),
                port: r.port.to_string(),
                quality: u32::from(r.quality),
                inp3: r.inp3,
            })
        });
        let rose = self.rose.iter().flat_map(|r| &r.routes).map(|r| {
            v1::route_add_request::Protocol::Rose(v1::rose::Route {
                prefix: Some(r.prefix.into()),
                digits: u32::from(r.mask.0),
                neighbour: Some(r.neighbour.into()),
                port: r.port.to_string(),
            })
        });
        netrom.chain(rose).collect()
    }
}

fn invalid(block: &str, field: &'static str, value: impl ToString) -> Refused {
    Refused::Invalid { block: block.to_owned(), field, value: value.to_string() }
}

fn missing(block: &str, field: &'static str) -> Refused {
    Refused::Missing { block: block.to_owned(), field }
}

fn text_of<'a>(
    node: &'a kdl::KdlNode,
    block: &str,
    field: &'static str,
) -> Result<&'a str, Refused> {
    node.get(0).and_then(kdl::KdlValue::as_string).ok_or_else(|| missing(block, field))
}

fn children<'a>(node: &'a kdl::KdlNode, block: &str) -> Result<&'a kdl::KdlDocument, Refused> {
    node.children().ok_or_else(|| missing(block, "a block"))
}

fn id(text: &str, block: &str, field: &'static str) -> Result<station::Id, Refused> {
    station::Id::try_from(text).map_err(|_| invalid(block, field, text))
}

fn id_of(node: &kdl::KdlNode, block: &str, field: &'static str) -> Result<station::Id, Refused> {
    id(text_of(node, block, field)?, block, field)
}

fn named<'a>(node: &'a kdl::KdlNode, block: &str, key: &'static str) -> Result<&'a str, Refused> {
    node.get(key).and_then(kdl::KdlValue::as_string).ok_or_else(|| missing(block, key))
}

fn port_name(text: &str, block: &str) -> Result<port::Name, Refused> {
    port::Name::parse(text).map_err(|_| invalid(block, "port", text))
}

fn callsign_in(doc: &kdl::KdlDocument, block: &str) -> Result<station::Id, Refused> {
    let node = doc.get("callsign").ok_or_else(|| missing(block, "callsign"))?;
    id_of(node, block, "callsign")
}

fn netrom(node: &kdl::KdlNode) -> Result<Netrom, Refused> {
    let doc = children(node, "netrom")?;
    let mut routes = Vec::new();
    let mut alias = None;
    for child in doc.nodes() {
        match child.name().value() {
            "callsign" => {}
            "alias" => {
                let text = text_of(child, "netrom", "alias")?;
                alias = Some(Alias::parse(text).map_err(|_| invalid("netrom", "alias", text))?);
            }
            "route" => routes.push(netrom_route(child)?),
            other => return Err(Refused::Unknown(format!("netrom {other}"))),
        }
    }
    Ok(Netrom { callsign: callsign_in(doc, "netrom")?, alias, routes })
}

fn netrom_route(node: &kdl::KdlNode) -> Result<NetromRoute, Refused> {
    const BLOCK: &str = "netrom route";
    let neighbour = id_of(node, BLOCK, "neighbour")?;
    let port = port_name(named(node, BLOCK, "port")?, BLOCK)?;
    let quality = node.get("quality").ok_or_else(|| missing(BLOCK, "quality"))?;
    let quality = quality
        .as_integer()
        .and_then(|q| u8::try_from(q).ok())
        .ok_or_else(|| invalid(BLOCK, "quality", quality))?;
    let inp3 = match node.get("inp3") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| invalid(BLOCK, "inp3", v))?,
    };
    Ok(NetromRoute { neighbour, port, quality, inp3 })
}

fn x121(text: &str, block: &str, field: &'static str) -> Result<rose::Address, Refused> {
    rose::Address::parse(text).map_err(|_| invalid(block, field, text))
}

fn rose_node(node: &kdl::KdlNode) -> Result<Rose, Refused> {
    let doc = children(node, "rose")?;
    let mut addresses = Vec::new();
    let mut routes = Vec::new();
    for child in doc.nodes() {
        match child.name().value() {
            "callsign" => {}
            "address" => {
                addresses.push(x121(text_of(child, "rose", "address")?, "rose", "address")?)
            }
            "route" => routes.push(rose_route(child)?),
            other => return Err(Refused::Unknown(format!("rose {other}"))),
        }
    }
    Ok(Rose { callsign: callsign_in(doc, "rose")?, addresses, routes })
}

fn rose_route(node: &kdl::KdlNode) -> Result<RoseRoute, Refused> {
    const BLOCK: &str = "rose route";
    let digits = text_of(node, BLOCK, "prefix")?;
    let prefix = u8::try_from(digits.len())
        .ok()
        .filter(|&n| (1..=10).contains(&n))
        .and_then(|_| rose::Address::parse(&format!("{digits:0<10}")).ok())
        .ok_or_else(|| invalid(BLOCK, "prefix", digits))?;
    let mask = match node.get("mask") {
        None => u8::try_from(digits.len()).ok().and_then(Mask::new),
        Some(m) => m.as_integer().and_then(|m| u8::try_from(m).ok()).and_then(Mask::new),
    }
    .ok_or_else(|| {
        invalid(BLOCK, "mask", node.get("mask").map_or(String::new(), ToString::to_string))
    })?;
    let neighbour = id(named(node, BLOCK, "via")?, BLOCK, "via")?;
    let port = port_name(named(node, BLOCK, "port")?, BLOCK)?;
    Ok(RoseRoute { prefix, mask, neighbour, port })
}

fn ham(node: &kdl::KdlNode) -> Result<arngll::Address, Refused> {
    let text = text_of(node, "arngll", "address")?;
    arngll::Address::parse(text).map_err(|_| invalid("arngll", "address", text))
}

fn port_node(node: &kdl::KdlNode) -> Result<Port, Refused> {
    let name = port_name(text_of(node, "port", "name")?, "port")?;
    let block = format!("port {name}");
    let mut port = Port { name, callsign: None, digipeat: Vec::new() };
    let Some(doc) = node.children() else {
        return Ok(port);
    };
    for child in doc.nodes() {
        match child.name().value() {
            "callsign" => port.callsign = Some(id_of(child, &block, "callsign")?),
            "digipeat" => {
                for entry in child.entries() {
                    let text =
                        entry.value().as_string().ok_or_else(|| missing(&block, "digipeat"))?;
                    port.digipeat.push(id(text, &block, "digipeat")?);
                }
            }
            other => return Err(Refused::Unknown(format!("{block} {other}"))),
        }
    }
    Ok(port)
}
