// SPDX-License-Identifier: ISC

use kdl::{KdlDocument, KdlNode, KdlValue};

use super::{File, FileError, Identity, NetromRoute, Port, Refused, Rose, RoseDigits, RoseRoute};
use crate::kdl::schema::{
    Args, Key, Positional, SERVICE_ADDRESS, Section, Type, key, some_values, values, with,
};
use crate::kdl::{kdl_children, kdl_str, nodes_named};
use crate::types::netrom::Alias;
use crate::types::{arngll, port, rose, station};

pub(crate) const NETROM_ROUTE: Key = with(
    "route",
    Type::Values,
    Args { positional: Positional::Exactly(1), properties: &["port", "quality", "inp3"] },
);

pub(crate) static ROSE: Section = Section {
    keys: &[
        key("callsign", Type::Value),
        key("address", Type::Values),
        with(
            "route",
            Type::Values,
            Args { positional: Positional::Exactly(1), properties: &["via", "port", "mask"] },
        ),
    ],
};

pub(crate) static PORT: Section =
    Section { keys: &[key("callsign", Type::Value), with("digipeat", Type::Value, some_values())] };

pub(crate) static NETROM: Section = Section { keys: &[key("id", Type::Value), NETROM_ROUTE] };

static NETROM_NODE: Section =
    Section { keys: &[key("id", Type::Value), key("alias", Type::Value), NETROM_ROUTE] };

pub(crate) static ARNGLL: Section = Section { keys: &[key("address", Type::Value)] };

static PACKETD: Section = Section { keys: &[key("address", Type::Addresses(&SERVICE_ADDRESS))] };

static FILE: Section = Section {
    keys: &[
        key("packetd", Type::Block(&PACKETD)),
        key("netrom", Type::Block(&NETROM_NODE)),
        key("rose", Type::Block(&ROSE)),
        key("arngll", Type::Block(&ARNGLL)),
        with("port", Type::Blocks(&PORT), values(1)),
    ],
};

struct Netrom {
    id: station::Id,
    alias: Option<Alias>,
    routes: Vec<NetromRoute>,
}

pub(super) fn file(text: &str) -> Result<File, FileError> {
    let doc: KdlDocument =
        text.parse().map_err(|e: kdl::KdlError| FileError::Kdl(e.to_string()))?;
    crate::kdl::schema::audit(text, &doc, &FILE)?;
    let netrom = kdl_children(&doc, "netrom").map(netrom_node).transpose()?;
    let rose = kdl_children(&doc, "rose").map(rose).transpose()?;
    let arngll = kdl_children(&doc, "arngll").map(arngll).transpose()?;
    let ports = nodes_named(&doc, "port").map(port).collect::<Result<Vec<_>, _>>()?;
    let identity = Identity::new(
        netrom.as_ref().map(|netrom| super::Netrom {
            id: netrom.id,
            alias: netrom.alias,
            routes: &netrom.routes,
        }),
        rose.as_ref(),
        arngll,
        &ports,
    );
    let packetd = kdl_children(&doc, "packetd").map(packetd).transpose()?;
    Ok(File { packetd, identity })
}

fn packetd(doc: &KdlDocument) -> Result<crate::dial::Address, Refused> {
    const ADDRESS: &str = "packetd.address";
    crate::kdl::service_address_in(doc, ADDRESS)?.ok_or_else(|| Refused::Missing(ADDRESS.into()))
}

fn netrom_node(doc: &KdlDocument) -> Result<Netrom, Refused> {
    let (id, routes) = netrom(doc)?;
    let alias = kdl_str(doc, "alias")?
        .map(|text| Alias::parse(&text).map_err(|e| invalid("netrom alias", &text, e.to_string())))
        .transpose()?;
    Ok(Netrom { id, alias, routes })
}

pub(crate) fn netrom(doc: &KdlDocument) -> Result<(station::Id, Vec<NetromRoute>), Refused> {
    const ID: &str = "netrom id";
    let id = kdl_str(doc, "id")?.ok_or_else(|| Refused::Missing(ID.into()))?;
    let routes = nodes_named(doc, "route").map(netrom_route).collect::<Result<Vec<_>, _>>()?;
    Ok((station_id_of(ID, &id)?, routes))
}

pub(crate) fn arngll(doc: &KdlDocument) -> Result<arngll::Address, Refused> {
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
    station::Id::parse(text).map_err(|e| invalid(key, text, format!("not a callsign: {e}")))
}

fn kdl_station_id(doc: &KdlDocument, key: &str) -> Result<Option<station::Id>, Refused> {
    kdl_str(doc, key)?.map(|text| station_id_of(key, &text)).transpose()
}

fn port_named(key: &str, text: &str) -> Result<port::Name, Refused> {
    port::Name::parse(text).map_err(|e| invalid(key, text, e.to_string()))
}

fn x121(key: &str, text: &str) -> Result<rose::Address, Refused> {
    rose::Address::parse(text).map_err(|e| invalid(key, text, e.to_string()))
}

pub(crate) fn netrom_route(node: &KdlNode) -> Result<NetromRoute, Refused> {
    const KEY: &str = "netrom route";
    let neighbour = station_id_of(KEY, positional(node, KEY)?)?;
    let port = port_named(KEY, named_string(node, KEY, "port")?)?;
    let quality = node.get("quality").ok_or_else(|| Refused::Missing(format!("{KEY} quality")))?;
    let quality = quality
        .as_integer()
        .and_then(|q| u8::try_from(q).ok())
        .ok_or_else(|| invalid(KEY, quality, "a quality is 0 to 255"))?;
    let inp3 = match node.get("inp3") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(|| invalid(KEY, v, "inp3 is #true or #false"))?,
    };
    Ok(NetromRoute { neighbour, port, quality, inp3 })
}

pub(crate) fn rose(doc: &KdlDocument) -> Result<Rose, Refused> {
    let callsign =
        kdl_station_id(doc, "callsign")?.ok_or_else(|| Refused::Missing("rose callsign".into()))?;
    let addresses = nodes_named(doc, "address")
        .map(|node| x121("rose address", positional(node, "rose address")?))
        .collect::<Result<Vec<_>, _>>()?;
    let routes = nodes_named(doc, "route").map(rose_route).collect::<Result<Vec<_>, _>>()?;
    Ok(Rose { callsign, addresses, routes })
}

fn rose_route(node: &KdlNode) -> Result<RoseRoute, Refused> {
    const KEY: &str = "rose route";
    let digits = positional(node, KEY)?;
    let length = u8::try_from(digits.len())
        .ok()
        .filter(|n| (1..=10).contains(n) && digits.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| invalid(KEY, digits, "a prefix is 1 to 10 digits"))?;
    let prefix = x121(KEY, &format!("{digits:0<10}"))?;
    let digits = match node.get("mask") {
        None => RoseDigits::new(length),
        Some(mask) => {
            mask.as_integer().and_then(|m| u8::try_from(m).ok()).and_then(RoseDigits::new)
        }
    }
    .ok_or_else(|| {
        invalid(
            KEY,
            node.get("mask").map_or(String::new(), ToString::to_string),
            "a mask is 0 to 10 digits",
        )
    })?;
    let neighbour = station_id_of(KEY, named_string(node, KEY, "via")?)?;
    let port = port_named(KEY, named_string(node, KEY, "port")?)?;
    Ok(RoseRoute { prefix, digits, neighbour, port })
}

pub(crate) fn port(node: &KdlNode) -> Result<Port, Refused> {
    let name = port_named("port", positional(node, "port")?)?;
    let key = format!("port {name}");
    let mut port = Port { name, callsign: None, digipeat: Vec::new() };
    let Some(doc) = node.children() else { return Ok(port) };
    port.callsign = kdl_station_id(doc, "callsign")?;
    for digipeat in nodes_named(doc, "digipeat") {
        for entry in digipeat.entries() {
            let text = entry
                .value()
                .as_string()
                .ok_or_else(|| invalid(&key, entry.value(), "a digipeat address is a callsign"))?;
            port.digipeat.push(station_id_of(&format!("{key} digipeat"), text)?);
        }
    }
    Ok(port)
}
