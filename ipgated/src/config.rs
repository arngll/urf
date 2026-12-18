// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::fmt;
use std::net::Ipv4Addr;

use kdl::{KdlDocument, KdlNode};
use urf::kdl::{
    Error, Invalid, argument, arguments, invalid, kdl_bool, kdl_children, kdl_str, nodes_named,
    required, string_of,
};
use urf::types::{port, station};
pub(crate) use urf::wire::ax25::Path;

mod schema;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) daemon: urf::dial::Address,
    pub(crate) telemetry: bool,
    pub(crate) interfaces: Vec<Interface>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) name: Name,
    pub(crate) port: port::Name,
    pub(crate) link: Link,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Link {
    Ax25(Ax25),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ax25 {
    pub(crate) id: station::Id,
    pub(crate) mode: Mode,
    pub(crate) neighbors: BTreeMap<station::Id, Neighbor>,
    pub(crate) arp: BTreeMap<Ipv4Addr, station::Id>,
}

impl Ax25 {
    pub(crate) fn mode_to(&self, station: station::Id) -> Mode {
        self.neighbors.get(&station).and_then(|neighbor| neighbor.mode).unwrap_or(self.mode)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub(crate) mode: Option<Mode>,
    pub(crate) via: Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Mode {
    #[default]
    Datagram,
    Vc,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Name(String);

impl Name {
    const MOST: usize = 15;

    pub(crate) fn new(name: &str) -> Option<Self> {
        let fits = (1..=Self::MOST).contains(&name.len());
        let plain = !name.chars().any(|c| matches!(c, '/' | ':') || c.is_whitespace());
        let dots = matches!(name, "." | "..");
        (fits && plain && !dots).then(|| Self(name.to_owned()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Config {
    pub(crate) fn parse(input: &str) -> Result<Self, Error> {
        let doc = schema::audited(input)?;
        let daemon = required(kdl_children(&doc, "daemon"), "daemon")?;
        let telemetry = kdl_bool(daemon, "telemetry")?.unwrap_or(false);
        let daemon =
            required(urf::kdl::service_address_in(daemon, "daemon.address")?, "daemon.address")?;
        let mut interfaces: Vec<Interface> = Vec::new();
        for node in nodes_named(&doc, "interface") {
            let interface = Interface::parse(node)?;
            admit(&interfaces, &interface)?;
            interfaces.push(interface);
        }
        Ok(Self { daemon, telemetry, interfaces })
    }
}

fn admit(interfaces: &[Interface], interface: &Interface) -> Result<(), Invalid> {
    if interfaces.iter().any(|known| known.name == interface.name) {
        return Err(invalid("interface", interface.name.as_str(), "named twice"));
    }
    let ax25 = |on: &Interface| matches!(on.link, Link::Ax25(_));
    if ax25(interface) && interfaces.iter().any(|known| ax25(known) && known.port == interface.port)
    {
        return Err(invalid(
            "interface port",
            &interface.port,
            "carries an AX.25 interface already",
        ));
    }
    Ok(())
}

impl Interface {
    fn parse(node: &KdlNode) -> Result<Self, Error> {
        let named = argument(node, "interface")?;
        let name = Name::new(&named).ok_or_else(|| {
            invalid(
                "interface",
                &named,
                "expected a device name of 1 to 15 bytes, with no '/', ':' or space, and not . or ..",
            )
        })?;
        let empty = KdlDocument::new();
        let block = node.children().unwrap_or(&empty);
        let parsed = || -> Result<Self, Error> {
            let port = required(kdl_str(block, "port")?, "port")?;
            let port =
                port::Name::parse(&port).map_err(|why| invalid("port", &port, why.to_string()))?;
            let ax25 = required(kdl_children(block, "ax25"), "ax25")?;
            let link = Link::Ax25(Ax25::parse(ax25).map_err(|e| e.under("ax25"))?);
            Ok(Self { name: name.clone(), port, link })
        };
        parsed().map_err(|e| e.under("interface"))
    }
}

impl Ax25 {
    fn parse(block: &KdlDocument) -> Result<Self, Error> {
        let id = required(kdl_str(block, "id")?, "id")?;
        let id = station(&id, "id")?;
        let mode = kdl_str(block, "mode")?.map(|mode| self::mode(&mode, "mode")).transpose()?;
        let mut neighbors = BTreeMap::new();
        for node in nodes_named(block, "neighbor") {
            let (station, neighbor) = neighbor(node).map_err(|e| e.under("neighbor"))?;
            if neighbors.insert(station, neighbor).is_some() {
                return Err(invalid("neighbor", station, "named twice").into());
            }
        }
        let mut arp = BTreeMap::new();
        for node in nodes_named(block, "arp") {
            let mut values = arguments(node).map(|value| string_of("arp", value));
            let (address, station) = (values.next(), values.next());
            let address = address.unwrap_or_else(|| Ok(String::new()))?;
            let at: Ipv4Addr = address
                .parse()
                .map_err(|_| invalid("arp", &address, "expected an IPv4 address"))?;
            let station = self::station(&station.unwrap_or_else(|| Ok(String::new()))?, "arp")?;
            if arp.insert(at, station).is_some() {
                return Err(invalid("arp", at, "named twice").into());
            }
        }
        Ok(Self { id, mode: mode.unwrap_or_default(), neighbors, arp })
    }
}

fn neighbor(node: &KdlNode) -> Result<(station::Id, Neighbor), Error> {
    let named = self::station(&argument(node, "neighbor")?, "neighbor")?;
    let mode = node
        .get("mode")
        .map(|value| string_of("mode", value).and_then(|mode| self::mode(&mode, "mode")))
        .transpose()?;
    let empty = KdlDocument::new();
    let block = node.children().unwrap_or(&empty);
    let via: Vec<String> = urf::kdl::kdl_strings(block, "via")?;
    let hops = via.iter().map(|hop| self::station(hop, "via")).collect::<Result<Vec<_>, _>>()?;
    let most = || invalid("via", via.join(" "), "expected at most 8 digipeaters");
    let via = Path::new(hops).map_err(|_| most())?;
    Ok((named, Neighbor { mode, via }))
}

fn station(text: &str, key: &str) -> Result<station::Id, Invalid> {
    station::Id::try_from(text).map_err(|why| invalid(key, text, why.to_string()))
}

fn mode(text: &str, key: &str) -> Result<Mode, Invalid> {
    match text {
        "datagram" => Ok(Mode::Datagram),
        "vc" => Ok(Mode::Vc),
        other => Err(invalid(key, other, "expected datagram or vc")),
    }
}

#[cfg(test)]
mod tests;
