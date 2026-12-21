// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;

use kdl::{KdlDocument, KdlNode};
use rustix::process::Uid;
use urf::kdl::{
    Error, Invalid, argument, integer_of, invalid, kdl_children, kdl_str, nodes_named, ranged,
    required, string_of,
};
use urf::types::netrom::Alias;
use urf::types::{port, rose, station};

mod schema;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) daemon: urf::dial::Address,
    pub(crate) socket: PathBuf,
    pub(crate) interfaces: Vec<Interface>,
    pub(crate) users: Vec<User>,
    pub(crate) neighbors: Vec<Neighbor>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) name: Name,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub(crate) address: station::Id,
    pub(crate) options: BTreeSet<Workaround>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, strum::Display, strum::EnumString)]
#[strum(serialize_all = "kebab-case")]
pub(crate) enum Workaround {
    DropFirstDatagramOctet,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name(String);

impl Name {
    const MAX_LEN: usize = 15;

    pub(crate) fn new(name: &str) -> Option<Self> {
        let fits = (1..=Self::MAX_LEN).contains(&name.len());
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
        let daemon =
            required(urf::kdl::service_address_in(daemon, "daemon.address")?, "daemon.address")?;
        Ok(Self {
            daemon,
            socket: socket(&doc)?,
            interfaces: interfaces(&doc)?,
            users: users(&doc)?,
            neighbors: neighbors(&doc)?,
        })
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

fn neighbors(doc: &KdlDocument) -> Result<Vec<Neighbor>, Invalid> {
    let mut neighbors: Vec<Neighbor> = Vec::new();
    for node in nodes_named(doc, "neighbor") {
        let neighbor = Neighbor::parse(node)?;
        if neighbors.iter().any(|known| known.address == neighbor.address) {
            return Err(invalid("neighbor", neighbor.address, "named twice"));
        }
        neighbors.push(neighbor);
    }
    Ok(neighbors)
}

impl Interface {
    fn parse(node: &KdlNode) -> Result<Self, Error> {
        let named = argument(node, "interface")?;
        let name = Name::new(&named).ok_or_else(|| {
            invalid(
                "interface",
                &named,
                "expected a name of 1 to 15 octets, with no '/', ':' or space, and not . or ..",
            )
        })?;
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

impl Neighbor {
    fn parse(node: &KdlNode) -> Result<Self, Invalid> {
        let named = argument(node, "neighbor")?;
        let address = station::Id::try_from(named.as_str())
            .map_err(|why| invalid("neighbor", &named, why.to_string()))?;
        let options = match node.children().and_then(|block| block.get("options")) {
            Some(options) => workarounds(address, options)?,
            None => BTreeSet::new(),
        };
        Ok(Self { address, options })
    }
}

fn workarounds(address: station::Id, options: &KdlNode) -> Result<BTreeSet<Workaround>, Invalid> {
    let key = format!("neighbor {address} options");
    let named = options.children().map_or(&[][..], KdlDocument::nodes);
    named
        .iter()
        .map(|node| {
            let name = node.name().value();
            name.parse().map_err(|_| invalid(&key, name, "no such option"))
        })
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

impl fmt::Display for Neighbor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "neighbor {}", self.address)?;
        for option in &self.options {
            write!(f, " {option}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
