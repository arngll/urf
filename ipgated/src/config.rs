// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use kdl::{KdlDocument, KdlNode};
pub(crate) use urf::ax25::wire::Path;
use urf::kdl::{
    Error, Invalid, argument, arguments, invalid, kdl_bool, kdl_children, kdl_str, nodes_named,
    required, string_of,
};
use urf::station;
use urf::{arngll, interface, port, rose};

use crate::device::Mtu;

mod schema;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) daemon: urf::dial::Address,
    pub(crate) telemetry: bool,
    pub(crate) interfaces: Vec<Interface>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) name: interface::Name,
    pub(crate) tap: bool,
    pub(crate) link: Link,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Link {
    Ax25(Ax25),
    Netrom(Netrom),
    Rose(Rose),
    Arngll(Arngll),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ax25 {
    pub(crate) port: port::Name,
    pub(crate) id: station::Id,
    pub(crate) mode: Mode,
    pub(crate) neighbors: BTreeMap<station::Id, Neighbor>,
    pub(crate) arp: BTreeMap<Ipv4Addr, station::Id>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Netrom {
    pub(crate) id: station::Id,
    pub(crate) hosts: BTreeMap<Ipv4Addr, station::Id>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rose {
    pub(crate) address: rose::Address,
    pub(crate) hosts: BTreeMap<Ipv4Addr, rose::Address>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Arngll {
    pub(crate) port: port::Name,
    pub(crate) address: arngll::Address,
    pub(crate) family: Family,
    pub(crate) neighbors: BTreeMap<arngll::Address, arngll::Address>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    Ipv4,
    Ipv6 { encapsulation: Encapsulation, identifier: arngll::Eui64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Encapsulation {
    Sixlowpan,
    Plain,
}

impl Ax25 {
    pub(crate) fn mode_to(&self, station: station::Id) -> Mode {
        self.neighbors.get(&station).and_then(|neighbor| neighbor.mode).unwrap_or(self.mode)
    }

    fn longest_path(&self) -> Option<(station::Id, &Path)> {
        let paths = self.neighbors.iter().map(|(station, neighbor)| (*station, &neighbor.via));
        paths.filter(|(_, via)| !via.is_empty()).max_by_key(|(_, via)| via.len())
    }

    pub(crate) fn largest_packet(&self, port_carries: usize) -> usize {
        self.longest_path().map_or(port_carries, |(_, via)| via.info_left(port_carries))
    }

    pub(crate) fn mtu(&self, paclen: usize) -> Result<usize, Invalid> {
        let mtu = self.largest_packet(paclen);
        let Some((neighbor, via)) = self.longest_path() else { return Ok(mtu) };
        if mtu >= usize::from(Mtu::LEAST) {
            return Ok(mtu);
        }
        let hops: Vec<String> = via.iter().map(ToString::to_string).collect();
        let reason = format!(
            "the path to {neighbor} leaves {mtu} of the {paclen} octets that port {} carries, \
             and IPv4 needs {}",
            self.port,
            Mtu::LEAST
        );
        Err(invalid("interface ax25 neighbor via", hops.join(" "), reason))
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
    if let Some(port) = taken(interfaces, interface, ax25_port) {
        return Err(invalid("interface ax25 port", port, "carries an AX.25 interface already"));
    }
    if let Some((address, port, _)) = taken(interfaces, interface, arngll_place) {
        let reason = format!("has an interface of that family on port {port} already");
        return Err(invalid("interface arngll address", address, reason));
    }
    Ok(())
}

fn taken<T: PartialEq>(
    interfaces: &[Interface],
    interface: &Interface,
    key: impl Fn(&Interface) -> Option<T>,
) -> Option<T> {
    let mine = key(interface)?;
    interfaces.iter().any(|known| key(known).as_ref() == Some(&mine)).then_some(mine)
}

fn ax25_port(on: &Interface) -> Option<port::Name> {
    match &on.link {
        Link::Ax25(ax25) => Some(ax25.port.clone()),
        Link::Netrom(_) | Link::Rose(_) | Link::Arngll(_) => None,
    }
}

fn arngll_place(on: &Interface) -> Option<(arngll::Address, port::Name, bool)> {
    match &on.link {
        Link::Arngll(arngll) => {
            Some((arngll.address, arngll.port.clone(), matches!(arngll.family, Family::Ipv4)))
        }
        Link::Ax25(_) | Link::Netrom(_) | Link::Rose(_) => None,
    }
}

impl Interface {
    fn parse(node: &KdlNode) -> Result<Self, Error> {
        let named = argument(node, "interface")?;
        let name = interface::Name::parse(&named)
            .map_err(|refused| invalid("interface", &named, refused.to_string()))?;
        let empty = KdlDocument::new();
        let block = node.children().unwrap_or(&empty);
        let blocks = ["ax25", "netrom", "rose", "arngll"].map(|key| kdl_children(block, key));
        let link = match blocks {
            [Some(ax25), None, None, None] => {
                Ax25::parse(ax25).map(Link::Ax25).map_err(|e| e.under("ax25"))
            }
            [None, Some(netrom), None, None] => {
                Netrom::parse(netrom).map(Link::Netrom).map_err(|e| e.under("netrom"))
            }
            [None, None, Some(rose), None] => {
                Rose::parse(rose).map(Link::Rose).map_err(|e| e.under("rose"))
            }
            [None, None, None, Some(arngll)] => {
                Arngll::parse(arngll).map(Link::Arngll).map_err(|e| e.under("arngll"))
            }
            [None, None, None, None] => {
                return Err(invalid("interface", &name, "names no link").into());
            }
            _ => return Err(invalid("interface", &name, "names more than one link").into()),
        };
        let tap = kdl_bool(block, "tap").map_err(|e| e.under("interface"))?.unwrap_or(false);
        Ok(Self { name, tap, link: link.map_err(|e| e.under("interface"))? })
    }
}

impl Ax25 {
    fn parse(block: &KdlDocument) -> Result<Self, Error> {
        let port = required(kdl_str(block, "port")?, "port")?;
        let port =
            port.parse::<port::Name>().map_err(|why| invalid("port", &port, why.to_string()))?;
        let id = self::id(block)?;
        let mode = kdl_str(block, "mode")?.map(|mode| self::mode(&mode, "mode")).transpose()?;
        let neighbors = neighbors(block)?;
        let arp = addresses(block, "arp", station)?;
        Ok(Self { port, id, mode: mode.unwrap_or_default(), neighbors, arp })
    }
}

impl Netrom {
    fn parse(block: &KdlDocument) -> Result<Self, Error> {
        Ok(Self { id: id(block)?, hosts: addresses(block, "host", station)? })
    }
}

impl Rose {
    fn parse(block: &KdlDocument) -> Result<Self, Error> {
        let address = required(kdl_str(block, "address")?, "address")?;
        let address = x121(&address, "address")?;
        Ok(Self { address, hosts: addresses(block, "host", x121)? })
    }
}

impl Arngll {
    fn parse(block: &KdlDocument) -> Result<Self, Error> {
        let port = required(kdl_str(block, "port")?, "port")?;
        let port =
            port.parse::<port::Name>().map_err(|why| invalid("port", &port, why.to_string()))?;
        let address = required(kdl_str(block, "address")?, "address")?;
        let address = ham(&address, "address")?;
        let family = family(block, address)?;
        Ok(Self { port, address, family, neighbors: relays(block)? })
    }
}

fn family(block: &KdlDocument, address: arngll::Address) -> Result<Family, Error> {
    let family = required(kdl_str(block, "family")?, "family")?;
    let encapsulation = kdl_str(block, "encapsulation")?;
    let encapsulation = match (family.as_str(), encapsulation.as_deref()) {
        ("ipv4", None) => return Ok(Family::Ipv4),
        ("ipv4", Some(said)) => {
            return Err(invalid("encapsulation", said, "only an ipv6 interface has one").into());
        }
        ("ipv6", None | Some("6lowpan")) => Encapsulation::Sixlowpan,
        ("ipv6", Some("plain")) => Encapsulation::Plain,
        ("ipv6", Some(said)) => {
            return Err(invalid("encapsulation", said, "expected 6lowpan or plain").into());
        }
        (other, _) => return Err(invalid("family", other, "expected ipv4 or ipv6").into()),
    };
    let identifier = address
        .ham_addr()
        .eui64()
        .ok_or_else(|| invalid("address", address, "has no ARNCE EUI-64 form, which IPv6 needs"))?;
    Ok(Family::Ipv6 { encapsulation, identifier })
}

fn relays(block: &KdlDocument) -> Result<BTreeMap<arngll::Address, arngll::Address>, Error> {
    let mut relays = BTreeMap::new();
    for node in nodes_named(block, "neighbor") {
        let station = ham(&argument(node, "neighbor")?, "neighbor")?;
        let relay = node.get("relay").map(|value| string_of("relay", value)).transpose()?;
        let relay = required(relay, "relay").map_err(|e| e.under("neighbor"))?;
        if relays.insert(station, ham(&relay, "relay")?).is_some() {
            return Err(invalid("neighbor", station, "named twice").into());
        }
    }
    Ok(relays)
}

fn ham(text: &str, key: &str) -> Result<arngll::Address, Invalid> {
    arngll::Address::parse(text).map_err(|why| invalid(key, text, why.to_string()))
}

fn x121(text: &str, key: &str) -> Result<rose::Address, Invalid> {
    text.parse::<rose::Address>().map_err(|why| invalid(key, text, why.to_string()))
}

fn id(block: &KdlDocument) -> Result<station::Id, Error> {
    let id = required(kdl_str(block, "id")?, "id")?;
    Ok(station(&id, "id")?)
}

fn neighbors(block: &KdlDocument) -> Result<BTreeMap<station::Id, Neighbor>, Error> {
    let mut neighbors = BTreeMap::new();
    for node in nodes_named(block, "neighbor") {
        let (station, neighbor) = neighbor(node).map_err(|e| e.under("neighbor"))?;
        if neighbors.insert(station, neighbor).is_some() {
            return Err(invalid("neighbor", station, "named twice").into());
        }
    }
    Ok(neighbors)
}

fn addresses<A>(
    block: &KdlDocument,
    key: &str,
    parse: impl Fn(&str, &str) -> Result<A, Invalid>,
) -> Result<BTreeMap<Ipv4Addr, A>, Error> {
    let mut addresses = BTreeMap::new();
    for node in nodes_named(block, key) {
        let (at, station) = address(node, key, &parse)?;
        if addresses.insert(at, station).is_some() {
            return Err(invalid(key, at, "named twice").into());
        }
    }
    Ok(addresses)
}

fn address<A>(
    node: &KdlNode,
    key: &str,
    parse: impl Fn(&str, &str) -> Result<A, Invalid>,
) -> Result<(Ipv4Addr, A), Error> {
    let mut values = arguments(node).map(|value| string_of(key, value));
    let (address, station) = (values.next(), values.next());
    let address = address.unwrap_or_else(|| Ok(String::new()))?;
    let at: Ipv4Addr =
        address.parse().map_err(|_| invalid(key, &address, "expected an IPv4 address"))?;
    let station = parse(&station.unwrap_or_else(|| Ok(String::new()))?, key)?;
    Ok((at, station))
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
    text.parse::<station::Id>().map_err(|why| invalid(key, text, why.to_string()))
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
