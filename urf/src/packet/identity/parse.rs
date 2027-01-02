// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use jiff::SignedDuration;
use kdl::{KdlDocument, KdlNode, KdlValue};

use super::{
    File, FileError, Identity, Netrom, NetromRoute, Packetd, Port, PortNeighbor, Refused, Reserve,
    Rose,
};
use crate::ax25::wire::Path;
use crate::kdl::schema::{
    Args, Key, Kind, Positional, SERVICE_ADDRESS, SOCKET_ADDRESS, Section, Type, key, kind,
    refused, some_values, values, with,
};
use crate::kdl::{
    duration_text, kdl_children, kdl_integer, kdl_node, kdl_str, named_options, nodes_named, shown,
};
use crate::netrom::Alias;
use crate::netrom::routing::Quality;
use crate::netrom::wire::{Inp3Settings, NegativeLimit};
use crate::packet::link::Mode;
use crate::packet::wire::Bounded;
use crate::rose::{Address, MaxCalls};
use crate::station::wire::{NeighborOptions, OptionRefused, PortIdentity};
use crate::station::{self, Ssid, SsidRange};
use crate::{arngll, flexnet, port, rose};

const NETROM_ROUTE: Key = with(
    "route",
    Type::Values,
    Args {
        positional: Positional::Exactly(1),
        properties: &["port", "quality", "inp3", "negative_limit"],
    },
);

pub static ROSE: Section = Section {
    keys: &[
        key("ax25", Type::Value),
        key("address", Type::Values),
        with(
            "route",
            Type::Entries(&ROSE_ROUTE),
            Args { positional: Positional::Exactly(1), properties: &["via", "port", "mask"] },
        ),
        with("node", Type::Values, values(2)),
        with(
            "prefix",
            Type::Entries(&PREFIX),
            Args { positional: Positional::Exactly(1), properties: &["mask"] },
        ),
    ],
};

static ROSE_ROUTE: Section = Section { keys: &[key("options", Type::Table(values(0)))] };

static PREFIX: Section = Section { keys: &[key("options", Type::Table(values(0)))] };

pub static PORT: Section = Section {
    keys: &[
        key("address", Type::Value),
        with("digipeat", Type::Value, some_values()),
        with(
            "neighbor",
            Type::Entries(&NEIGHBOR),
            Args { positional: Positional::Exactly(1), properties: &["via", "mode", "max_calls"] },
        ),
    ],
};

static NEIGHBOR: Section = Section { keys: &[key("options", Type::Table(values(0)))] };

pub static NETROM: Section = Section { keys: &[key("id", Type::Value), NETROM_ROUTE] };

static NETROM_NODE: Section =
    Section { keys: &[key("id", Type::Value), key("alias", Type::Value), NETROM_ROUTE] };

const FLEXNET_NEIGHBOR: Key = with(
    "neighbor",
    Type::Values,
    Args { positional: Positional::Exactly(1), properties: &["port", "passive", "relaxed"] },
);

pub static FLEXNET: Section =
    Section { keys: &[key("id", Type::Value), key("highest_ssid", Type::Value), FLEXNET_NEIGHBOR] };

pub static ARNGLL: Section = Section { keys: &[key("address", Type::Value)] };

static RESERVED: [Kind; 3] =
    [kind("netrom", 1), kind("rose", 1), refused("ax25", "an AX.25 address needs no reservation")];

pub static RESERVE: Section = Section { keys: &[key("address", Type::Addresses(&RESERVED))] };

static PACKETD: Section = Section {
    keys: &[
        key("control", Type::Addresses(&SOCKET_ADDRESS)),
        key("server", Type::Addresses(&SERVICE_ADDRESS)),
    ],
};

static FILE: Section = Section {
    keys: &[
        key("packetd", Type::Block(&PACKETD)),
        key("operator", Type::Value),
        key("netrom", Type::Block(&NETROM_NODE)),
        key("rose", Type::Block(&ROSE)),
        key("flexnet", Type::Block(&FLEXNET)),
        key("arngll", Type::Block(&ARNGLL)),
        key("reserve", Type::Block(&RESERVE)),
        with("port", Type::Blocks(&PORT), values(1)),
    ],
};

pub(super) fn file(text: &str) -> Result<File, FileError> {
    let doc: KdlDocument =
        text.parse().map_err(|e: kdl::KdlError| FileError::Kdl(e.to_string()))?;
    crate::kdl::schema::audit(text, &doc, &FILE)?;
    let node = kdl_children(&doc, "netrom");
    let netrom = node.map(netrom).transpose()?;
    let alias = node.map(netrom_alias).transpose()?.flatten();
    let rose = kdl_children(&doc, "rose").map(rose).transpose()?;
    let flexnet = kdl_children(&doc, "flexnet").map(flexnet).transpose()?;
    let arngll = kdl_children(&doc, "arngll").map(arngll).transpose()?;
    let ports = nodes_named(&doc, "port").map(port).collect::<Result<Vec<_>, _>>()?;
    let reserve = kdl_children(&doc, "reserve").map(reserve).transpose()?.unwrap_or_default();
    reserve.beside(netrom.as_ref(), rose.as_ref())?;
    let identity = Identity::new(
        netrom.as_ref(),
        alias,
        rose.as_ref(),
        flexnet.as_ref(),
        arngll,
        &ports,
        &reserve,
    );
    let packetd = kdl_children(&doc, "packetd").map(packetd).transpose()?;
    let operator = kdl_station_id(&doc, "operator")?;
    Ok(File { packetd, operator, identity })
}

fn packetd(doc: &KdlDocument) -> Result<Packetd, Refused> {
    const CONTROL: &str = "packetd.control";
    let control = kdl_node(doc, "control").ok_or_else(|| Refused::Missing(CONTROL.into()))?;
    let server = kdl_node(doc, "server")
        .map(|node| crate::kdl::service_address(node, "packetd.server"))
        .transpose()?;
    Ok(Packetd { control: crate::kdl::socket_path(control, CONTROL)?, server })
}

pub fn netrom(doc: &KdlDocument) -> Result<Netrom, Refused> {
    const ID: &str = "netrom id";
    let id = kdl_str(doc, "id")?.ok_or_else(|| Refused::Missing(ID.into()))?;
    let routes = nodes_named(doc, "route").map(netrom_route).collect::<Result<Vec<_>, _>>()?;
    Ok(Netrom { id: station_id_of(ID, &id)?, routes })
}

fn netrom_alias(doc: &KdlDocument) -> Result<Option<Alias>, Refused> {
    kdl_str(doc, "alias")?
        .map(|text| Alias::parse(&text).map_err(|e| invalid("netrom alias", &text, e.to_string())))
        .transpose()
}

pub fn reserve(doc: &KdlDocument) -> Result<Reserve, Refused> {
    let mut reserve = Reserve::default();
    for node in nodes_named(doc, "address") {
        let key = format!("reserve address {}", positional(node, "reserve address")?);
        let text = node
            .get(1)
            .and_then(KdlValue::as_string)
            .ok_or_else(|| Refused::Missing(key.clone()))?;
        let (address, first) = if node.get(0).and_then(KdlValue::as_string) == Some("rose") {
            let address = x121(&key, text)?;
            (address.to_string(), reserve.rose.insert(address))
        } else {
            let address =
                text.parse::<station::Id>().map_err(|e| invalid(&key, text, e.to_string()))?;
            (address.to_string(), reserve.netrom.insert(address))
        };
        if !first {
            return Err(invalid(&key, address, "listed twice"));
        }
    }
    Ok(reserve)
}

pub fn arngll(doc: &KdlDocument) -> Result<arngll::Address, Refused> {
    const ADDRESS: &str = "arngll address";
    let text = kdl_str(doc, "address")?.ok_or_else(|| Refused::Missing(ADDRESS.into()))?;
    arngll::Address::parse(&text).map_err(|e| invalid(ADDRESS, &text, e.to_string()))
}

fn invalid(key: &str, value: impl std::fmt::Display, reason: impl Into<String>) -> Refused {
    crate::kdl::invalid(key, value, reason).into()
}

fn positional<'a>(node: &'a KdlNode, key: &str) -> Result<&'a str, Refused> {
    node.entries()
        .iter()
        .find(|e| e.name().is_none())
        .and_then(|e| e.value().as_string())
        .ok_or_else(|| Refused::Missing(key.to_owned()))
}

fn named_string<'a>(node: &'a KdlNode, key: &str, name: &str) -> Result<&'a str, Refused> {
    node.get(name)
        .and_then(KdlValue::as_string)
        .ok_or_else(|| Refused::Missing(format!("{key} {name}")))
}

fn station_id_of(key: &str, text: &str) -> Result<station::Id, Refused> {
    text.parse::<station::Id>().map_err(|e| invalid(key, text, format!("not an address: {e}")))
}

fn kdl_station_id(doc: &KdlDocument, key: &str) -> Result<Option<station::Id>, Refused> {
    kdl_str(doc, key)?.map(|text| station_id_of(key, &text)).transpose()
}

fn port_named(key: &str, text: &str) -> Result<port::Name, Refused> {
    text.parse::<port::Name>().map_err(|e| invalid(key, text, e.to_string()))
}

fn x121(key: &str, text: &str) -> Result<Address, Refused> {
    text.parse::<Address>().map_err(|e| invalid(key, text, e.to_string()))
}

fn netrom_route(node: &KdlNode) -> Result<NetromRoute, Refused> {
    const KEY: &str = "netrom route";
    let neighbor = station_id_of(KEY, positional(node, KEY)?)?;
    let port = port_named(KEY, named_string(node, KEY, "port")?)?;
    let quality = node.get("quality").ok_or_else(|| Refused::Missing(format!("{KEY} quality")))?;
    let quality = quality
        .as_integer()
        .and_then(|q| u8::try_from(q).ok())
        .and_then(Quality::new)
        .ok_or_else(|| invalid(KEY, quality, "a quality is 1 to 255"))?;
    let inp3 = inp3(node, KEY)?;
    Ok(NetromRoute { neighbor, port, quality, inp3 })
}

fn inp3(node: &KdlNode, key: &str) -> Result<Option<Inp3Settings>, Refused> {
    let measured = flag(node, key, "inp3")?;
    let Some(value) = node.get("negative_limit") else {
        return Ok(measured.then(Inp3Settings::default));
    };
    if !measured {
        let why = "negative_limit is for a neighbor with inp3=#true";
        return Err(invalid(key, shown(value), why));
    }
    let limit = value.as_string().ok_or(NotANegativeLimit).and_then(str::parse);
    let negative_limit = limit.map_err(|e| invalid(key, shown(value), e.to_string()))?;
    Ok(Some(Inp3Settings { negative_limit }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a negative_limit is a time more than zero, such as \"30s\", or \"none\"")]
pub struct NotANegativeLimit;

impl FromStr for NegativeLimit {
    type Err = NotANegativeLimit;

    fn from_str(text: &str) -> Result<Self, NotANegativeLimit> {
        if text == "none" {
            return Ok(Self::NONE);
        }
        duration_text(text).and_then(Self::after).ok_or(NotANegativeLimit)
    }
}

impl fmt::Display for NegativeLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(limit) = self.get() else {
            return f.write_str("none");
        };
        let limit = SignedDuration::try_from(limit).unwrap_or(SignedDuration::MAX);
        write!(f, "{limit:#}")
    }
}

pub fn rose(doc: &KdlDocument) -> Result<Rose, Refused> {
    let node = rose_node(doc)?;
    let routes = nodes_named(doc, "route").map(rose_route).collect::<Result<Vec<_>, _>>()?;
    Ok(Rose { node, routes, named_nodes: rose_named_nodes(doc)? })
}

fn rose_named_nodes(doc: &KdlDocument) -> Result<Vec<rose::wire::NamedNode>, Refused> {
    const KEY: &str = "rose node";
    let mut named: Vec<rose::wire::NamedNode> = Vec::new();
    for node in nodes_named(doc, "node") {
        let address = x121(KEY, positional(node, KEY)?)?;
        let ax25 = node
            .get(1)
            .and_then(KdlValue::as_string)
            .ok_or_else(|| Refused::Missing(format!("{KEY} {address}")))?;
        let ax25 = station_id_of(KEY, ax25)?;
        if named.iter().any(|other| other.ax25 == ax25) {
            return Err(invalid(KEY, ax25, "listed twice"));
        }
        named.push(rose::wire::NamedNode { ax25, address });
    }
    Ok(named)
}

fn rose_node(doc: &KdlDocument) -> Result<rose::wire::Node, Refused> {
    let ax25 = kdl_station_id(doc, "ax25")?.ok_or_else(|| Refused::Missing("rose ax25".into()))?;
    let mut addresses = nodes_named(doc, "address")
        .map(|node| x121("rose address", positional(node, "rose address")?));
    let address = addresses.next().ok_or_else(|| Refused::Missing("rose address".into()))??;
    let coverage = addresses.collect::<Result<Vec<_>, _>>()?;
    Ok(rose::wire::Node { ax25, address, coverage, far_ends: prefix_blocks(doc)? })
}

fn prefix_blocks(doc: &KdlDocument) -> Result<rose::wire::FarEnds, Refused> {
    const KEY: &str = "rose prefix";
    let mut far_ends = rose::wire::FarEnds::new();
    for node in nodes_named(doc, "prefix") {
        let (address, digits) = rose_prefix(KEY, node)?;
        let options = prefix_options(KEY, node)?;
        if far_ends.insert(address.prefix(digits.get()), options).is_some() {
            return Err(invalid(KEY, positional(node, KEY)?, "a prefix is given once"));
        }
    }
    Ok(far_ends)
}

fn prefix_options(key: &str, node: &KdlNode) -> Result<BTreeSet<rose::wire::Workaround>, Refused> {
    let key = format!("{key} {} options", positional(node, key)?);
    let mut options = BTreeSet::new();
    for name in named_options(node) {
        let option = rose::wire::Workaround::for_a_far_end(name)
            .map_err(|why| invalid(&key, name, why.to_string()))?;
        if !options.insert(option) {
            return Err(invalid(&key, name, OptionRefused::Twice.to_string()));
        }
    }
    if options.is_empty() { Err(Refused::Missing(key)) } else { Ok(options) }
}

fn rose_route(node: &KdlNode) -> Result<rose::wire::Route, Refused> {
    const KEY: &str = "rose route";
    if node.children().is_some_and(|doc| doc.get("options").is_some()) {
        let reason = "a call's options are set by address, in a prefix block";
        return Err(invalid(KEY, "options", reason));
    }
    let (prefix, digits) = rose_prefix(KEY, node)?;
    let neighbor = station_id_of(KEY, named_string(node, KEY, "via")?)?;
    let port = port_named(KEY, named_string(node, KEY, "port")?)?;
    Ok(rose::wire::Route { prefix, digits, neighbor, port })
}

fn rose_prefix(key: &str, node: &KdlNode) -> Result<(Address, Bounded<0, 10>), Refused> {
    let digits = positional(node, key)?;
    let length = u8::try_from(digits.len())
        .ok()
        .filter(|n| (1..=10).contains(n) && digits.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| invalid(key, digits, "a prefix is 1 to 10 digits"))?;
    let prefix = x121(key, &format!("{digits:0<10}"))?;
    let digits = match node.get("mask") {
        None => Bounded::new(u32::from(length)),
        Some(mask) => mask.as_integer().and_then(|m| u32::try_from(m).ok()).and_then(Bounded::new),
    }
    .ok_or_else(|| {
        invalid(
            key,
            node.get("mask").map_or(String::new(), ToString::to_string),
            "a mask is 0 to 10 digits",
        )
    })?;
    Ok((prefix, digits))
}

pub fn flexnet(doc: &KdlDocument) -> Result<flexnet::wire::Node, Refused> {
    const ID: &str = "flexnet id";
    const NEIGHBOR: &str = "flexnet neighbor";
    let id = kdl_str(doc, "id")?.ok_or_else(|| Refused::Missing(ID.into()))?;
    let id = station_id_of(ID, &id)?;
    let ssids = flexnet_ssids(doc, id.ssid())?;
    let addresses = flexnet::Addresses { callsign: id.callsign(), ssids };
    let mut flexnet = flexnet::wire::Node::new(addresses);
    for node in nodes_named(doc, "neighbor") {
        let address = station_id_of(NEIGHBOR, positional(node, NEIGHBOR)?)?;
        let port = port_named(NEIGHBOR, named_string(node, NEIGHBOR, "port")?)?;
        let passive = flag(node, NEIGHBOR, "passive")?;
        let relaxed = flag(node, NEIGHBOR, "relaxed")?;
        let neighbor = flexnet::wire::Neighbor { port, passive, relaxed };
        flexnet
            .add_neighbor(address, neighbor)
            .map_err(|why| invalid(NEIGHBOR, address, why.to_string()))?;
    }
    Ok(flexnet)
}

fn flexnet_ssids(doc: &KdlDocument, lowest: Ssid) -> Result<SsidRange, Refused> {
    const KEY: &str = "flexnet highest_ssid";
    let Some(given) = kdl_integer(doc, "highest_ssid")? else {
        return Ok(lowest.into());
    };
    let highest = u8::try_from(given).ok().and_then(|n| Ssid::try_from(n).ok());
    let highest = highest.ok_or_else(|| invalid(KEY, given, "an SSID is 0 to 15"))?;
    SsidRange::new(lowest, highest)
        .ok_or_else(|| invalid(KEY, given, "it is below the SSID of the node's address"))
}

fn port_neighbor(key: &str, node: &KdlNode) -> Result<PortNeighbor, Refused> {
    let address = station_id_of(key, positional(node, key)?)?;
    let via = parsed(node, key, "via", path)?.unwrap_or(Path::DIRECT);
    let mode = parsed(node, key, "mode", mode)?;
    let max_calls = neighbor_max_calls(&format!("{key} {address}"), node)?;
    let options = neighbor_options(key, node)?;
    Ok(PortNeighbor { address, via, mode, max_calls, options })
}

fn neighbor_max_calls(key: &str, node: &KdlNode) -> Result<Option<MaxCalls>, Refused> {
    let Some(limit) = node.get("max_calls") else {
        return Ok(None);
    };
    let key = format!("{key} max_calls");
    limit
        .as_integer()
        .and_then(|n| u32::try_from(n).ok())
        .and_then(|n| MaxCalls::try_from(n).ok())
        .map(Some)
        .ok_or_else(|| invalid(&key, limit, "a channel limit is 1 to 4095"))
}

fn neighbor_options(key: &str, node: &KdlNode) -> Result<NeighborOptions, Refused> {
    let key = format!("{key} options");
    let mut given = NeighborOptions::default();
    for name in named_options(node) {
        given.add_named(name).map_err(|why| invalid(&key, name, why.to_string()))?;
    }
    Ok(given)
}

fn parsed<T>(
    node: &KdlNode,
    key: &str,
    name: &str,
    parse: fn(&str, &str) -> Result<T, Refused>,
) -> Result<Option<T>, Refused> {
    node.get(name).map(|_| parse(key, named_string(node, key, name)?)).transpose()
}

fn flag(node: &KdlNode, key: &str, name: &str) -> Result<bool, Refused> {
    let Some(value) = node.get(name) else {
        return Ok(false);
    };
    value.as_bool().ok_or_else(|| invalid(key, value, format!("{name} is #true or #false")))
}

fn path(key: &str, text: &str) -> Result<Path, Refused> {
    let hops = text.split(',').map(str::trim).filter(|hop| !hop.is_empty());
    let hops = hops.map(|hop| station_id_of(key, hop)).collect::<Result<Vec<_>, _>>()?;
    Path::new(hops).map_err(|_| invalid(key, text, "a path is at most 8 digipeaters"))
}

fn mode(key: &str, text: &str) -> Result<Mode, Refused> {
    let named = text.split_once(' ').and_then(|(modulation, framing)| {
        Some(Mode { modulation: modulation.parse().ok()?, framing: framing.parse().ok()? })
    });
    named.ok_or_else(|| invalid(key, text, "a mode is a modulation and a framing"))
}

pub fn port(node: &KdlNode) -> Result<Port, Refused> {
    let name = port_named("port", positional(node, "port")?)?;
    let key = format!("port {name}");
    let mut port = PortIdentity { port: name, digipeat: Vec::new(), address: None };
    let Some(doc) = node.children() else {
        return Ok(Port { identity: port, neighbors: Vec::new() });
    };
    port.address = kdl_station_id(doc, "address")?;
    for digipeat in nodes_named(doc, "digipeat") {
        for entry in digipeat.entries() {
            let text = entry.value().as_string().ok_or_else(|| {
                invalid(
                    &key,
                    entry.value(),
                    "a digipeat address is a callsign, with or without an SSID",
                )
            })?;
            port.digipeat.push(station_id_of(&format!("{key} digipeat"), text)?);
        }
    }
    let named = format!("{key} neighbor");
    let neighbors = nodes_named(doc, "neighbor").map(|node| port_neighbor(&named, node));
    Ok(Port { identity: port, neighbors: neighbors.collect::<Result<_, _>>()? })
}
