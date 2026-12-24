// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use kdl::{KdlDocument, KdlNode};
use rustix::process::Uid;
use urf::kdl::{
    Error, Invalid, argument, integer_of, invalid, kdl_children, kdl_node, kdl_str, named_options,
    nodes_named, ranged, required, string_of,
};
use urf::types::netrom::Alias;
use urf::types::{interface, port, rose, station};

mod schema;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) daemon: Daemon,
    pub(crate) socket: PathBuf,
    pub(crate) interfaces: Vec<Interface>,
    pub(crate) users: Vec<User>,
    pub(crate) neighbors: Neighbors,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Daemon {
    pub(crate) address: urf::dial::Address,
    pub(crate) control: Option<urf::dial::SocketPath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) name: interface::Name,
    pub(crate) addressing: Addressing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Addressing {
    Ax25 { port: port::Name, id: station::Id },
    Netrom { id: station::Id, alias: Option<Alias> },
    Rose { address: rose::Address },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Address {
    Ax25(station::Id),
    Netrom(station::Id),
    Rose(rose::Address),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct User {
    pub(crate) uid: Uid,
    pub(crate) id: station::Id,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Neighbors(pub(crate) BTreeMap<station::Id, BTreeSet<Erratum>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, strum::Display, strum::EnumString)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum Erratum {
    DropFirstDatagramOctet,
}

impl Config {
    pub(crate) fn parse(input: &str) -> Result<Self, Error> {
        let doc = schema::audited(input)?;
        Ok(Self {
            daemon: Daemon::parse(required(kdl_children(&doc, "daemon"), "daemon")?)?,
            socket: socket(&doc)?,
            interfaces: interfaces(&doc)?,
            users: users(&doc)?,
            neighbors: Neighbors::parse(&doc)?,
        })
    }
}

impl Daemon {
    fn parse(doc: &KdlDocument) -> Result<Self, Error> {
        let address = urf::kdl::service_address_in(doc, "daemon.address")?;
        let control = kdl_node(doc, "control")
            .map(|node| urf::kdl::socket_path(node, "daemon.control"))
            .transpose()?;
        Ok(Self { address: required(address, "daemon.address")?, control })
    }
}

impl fmt::Display for Daemon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.address)?;
        match &self.control {
            Some(control) => write!(f, ", routes changed at {control}"),
            None => Ok(()),
        }
    }
}

fn socket(doc: &KdlDocument) -> Result<PathBuf, Invalid> {
    match kdl_str(doc, "socket")? {
        None => Ok(PathBuf::from(rax25_wire::SOCKET_PATH)),
        Some(path) if path.is_empty() => Err(invalid("socket", "", "expected a path")),
        Some(path) => Ok(PathBuf::from(path)),
    }
}

fn interfaces(doc: &KdlDocument) -> Result<Vec<Interface>, Error> {
    let mut interfaces: Vec<Interface> = Vec::new();
    for node in nodes_named(doc, "interface") {
        let interface = Interface::parse(node)?;
        admit(&interfaces, &interface)?;
        interfaces.push(interface);
    }
    Ok(interfaces)
}

fn admit(interfaces: &[Interface], interface: &Interface) -> Result<(), Invalid> {
    let name = &interface.name;
    if interfaces.iter().any(|known| known.name == *name) {
        return Err(invalid("interface", name, "named twice"));
    }
    let address = interface.addressing.address();
    match interfaces.iter().find(|known| known.addressing.address() == address) {
        Some(known) => {
            Err(invalid("interface", name, format!("has the address of {}", known.name)))
        }
        None => Ok(()),
    }
}

fn users(doc: &KdlDocument) -> Result<Vec<User>, Invalid> {
    let mut users: Vec<User> = Vec::new();
    for node in nodes_named(doc, "user") {
        let user = User::parse(node)?;
        if users.iter().any(|known| known.uid == user.uid) {
            return Err(invalid("user", user.uid.as_raw(), "named twice"));
        }
        users.push(user);
    }
    Ok(users)
}

impl Interface {
    fn parse(node: &KdlNode) -> Result<Self, Error> {
        let named = argument(node, "interface")?;
        let name = interface::Name::parse(&named)
            .map_err(|refused| invalid("interface", &named, refused.to_string()))?;
        let empty = KdlDocument::new();
        let block = node.children().unwrap_or(&empty);
        let blocks = ["ax25", "netrom", "rose"].map(|key| kdl_children(block, key));
        let addressing = match blocks {
            [Some(ax25), None, None] => Addressing::ax25(ax25).map_err(|e| e.under("ax25")),
            [None, Some(netrom), None] => Addressing::netrom(netrom).map_err(|e| e.under("netrom")),
            [None, None, Some(rose)] => Addressing::rose(rose).map_err(|e| e.under("rose")),
            [None, None, None] => return Err(invalid("interface", &name, "names no family").into()),
            _ => return Err(invalid("interface", &name, "names more than one family").into()),
        };
        Ok(Self { name, addressing: addressing.map_err(|e| e.under("interface"))? })
    }
}

impl Addressing {
    pub(crate) fn address(&self) -> Address {
        match self {
            Self::Ax25 { id, .. } => Address::Ax25(*id),
            Self::Netrom { id, .. } => Address::Netrom(*id),
            Self::Rose { address } => Address::Rose(*address),
        }
    }

    fn ax25(block: &KdlDocument) -> Result<Self, Error> {
        let port = required(kdl_str(block, "port")?, "port")?;
        let port =
            port::Name::parse(&port).map_err(|why| invalid("port", &port, why.to_string()))?;
        Ok(Self::Ax25 { port, id: id(block)? })
    }

    fn netrom(block: &KdlDocument) -> Result<Self, Error> {
        let id = id(block)?;
        let alias = kdl_str(block, "alias")?
            .map(|alias| {
                Alias::parse(&alias).map_err(|why| invalid("alias", &alias, why.to_string()))
            })
            .transpose()?;
        Ok(Self::Netrom { id, alias })
    }

    fn rose(block: &KdlDocument) -> Result<Self, Error> {
        let address = required(kdl_str(block, "address")?, "address")?;
        let address = rose::Address::parse_str(&address)
            .map_err(|why| invalid("address", &address, why.to_string()))?;
        Ok(Self::Rose { address })
    }
}

fn id(block: &KdlDocument) -> Result<station::Id, Error> {
    let id = required(kdl_str(block, "id")?, "id")?;
    let parsed =
        station::Id::try_from(id.as_str()).map_err(|why| invalid("id", &id, why.to_string()))?;
    Ok(parsed)
}

impl User {
    const MAX_UID: i128 = u32::MAX as i128 - 1;

    fn parse(node: &KdlNode) -> Result<Self, Invalid> {
        let (Some(uid), Some(address)) = (node.get(0), node.get(1)) else {
            return Err(invalid("user", "", "expected a user id and an address"));
        };
        let uid: u32 = ranged("user", integer_of("user", uid)?, 0, Self::MAX_UID)?;
        let address = string_of("user", address)?;
        let id = station::Id::try_from(address.as_str())
            .map_err(|why| invalid("user", &address, why.to_string()))?;
        Ok(Self { uid: Uid::from_raw(uid), id })
    }
}

impl Neighbors {
    fn parse(doc: &KdlDocument) -> Result<Self, Invalid> {
        let mut neighbors = BTreeMap::new();
        for node in nodes_named(doc, "neighbor") {
            let named = argument(node, "neighbor")?;
            let address = station::Id::try_from(named.as_str())
                .map_err(|why| invalid("neighbor", &named, why.to_string()))?;
            if neighbors.insert(address, errata(address, node)?).is_some() {
                return Err(invalid("neighbor", address, "named twice"));
            }
        }
        Ok(Self(neighbors))
    }

    pub(crate) fn reproduces(&self, erratum: Erratum, toward: station::Id) -> bool {
        self.0.get(&toward).is_some_and(|errata| errata.contains(&erratum))
    }
}

fn errata(address: station::Id, neighbor: &KdlNode) -> Result<BTreeSet<Erratum>, Invalid> {
    let key = format!("neighbor {address} options");
    named_options(neighbor)
        .map(|name| name.parse().map_err(|_| invalid(&key, name, "no such option")))
        .collect()
}

impl fmt::Display for Addressing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ax25 { port, id } => write!(f, "ax25 {id} on {port}"),
            Self::Netrom { id, alias: Some(alias) } => write!(f, "netrom {id} alias {alias}"),
            Self::Netrom { id, alias: None } => write!(f, "netrom {id}"),
            Self::Rose { address } => write!(f, "rose {address}"),
        }
    }
}

impl fmt::Display for User {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "user {} {}", self.uid.as_raw(), self.id)
    }
}

impl fmt::Display for Neighbors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (address, errata) in &self.0 {
            write!(f, "neighbor {address}")?;
            for erratum in errata {
                write!(f, " {erratum}")?;
            }
            writeln!(f)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
