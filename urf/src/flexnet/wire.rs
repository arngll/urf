// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use packet_api::v1;

use crate::packet::wire::{Malformed, octet, port_name, required};
use crate::port;
use crate::station::{Id, Ssid, SsidRange};

use super::Addresses;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Neighbor {
    pub port: port::Name,
    pub passive: bool,
}

pub type Neighbors = BTreeMap<Id, Neighbor>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub addresses: Addresses,
    pub neighbors: Neighbors,
}

impl TryFrom<v1::flexnet::Addresses> for Addresses {
    type Error = Malformed;

    fn try_from(addresses: v1::flexnet::Addresses) -> Result<Self, Malformed> {
        const HIGHEST: &str = "highest_ssid";
        let lowest: Id = required(addresses.lowest, "lowest")?;
        let highest = Ssid::try_from(octet(HIGHEST, addresses.highest_ssid)?)
            .map_err(|why| Malformed::new(HIGHEST, why))?;
        let ssids = SsidRange::new(lowest.ssid(), highest)
            .ok_or_else(|| Malformed::new(HIGHEST, "it is below the lowest"))?;
        Ok(Self { callsign: lowest.callsign(), ssids })
    }
}

impl From<Addresses> for v1::flexnet::Addresses {
    fn from(addresses: Addresses) -> Self {
        Self {
            lowest: Some(addresses.lowest().into()),
            highest_ssid: u8::from(addresses.ssids.highest()).into(),
        }
    }
}

fn neighbors(listed: Vec<v1::flexnet::Neighbor>) -> Result<Neighbors, Malformed> {
    let mut neighbors = Neighbors::new();
    for (at, listed) in listed.into_iter().enumerate() {
        let within = |why: Malformed| why.within(&format!("neighbors[{at}]"));
        let address: Id = required(listed.address, "address").map_err(within)?;
        let port = port_name("port", &listed.port).map_err(within)?;
        let neighbor = Neighbor { port, passive: listed.passive };
        if neighbors.insert(address, neighbor).is_some() {
            return Err(within(Malformed::new("address", format!("{address} is named twice"))));
        }
    }
    Ok(neighbors)
}

impl TryFrom<v1::flexnet::Node> for Node {
    type Error = Malformed;

    fn try_from(node: v1::flexnet::Node) -> Result<Self, Malformed> {
        Ok(Self {
            addresses: required(node.addresses, "addresses")?,
            neighbors: neighbors(node.neighbors)?,
        })
    }
}

impl From<Node> for v1::flexnet::Node {
    fn from(node: Node) -> Self {
        let neighbors = node.neighbors.into_iter().map(|(address, neighbor)| {
            let Neighbor { port, passive } = neighbor;
            v1::flexnet::Neighbor { address: Some(address.into()), port: port.into(), passive }
        });
        Self { addresses: Some(node.addresses.into()), neighbors: neighbors.collect() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    pub addresses: Addresses,
    pub cost: NonZeroU32,
    pub neighbor: Id,
    pub port: port::Name,
    pub held_down: bool,
}

impl TryFrom<v1::flexnet::Destination> for Destination {
    type Error = Malformed;

    fn try_from(destination: v1::flexnet::Destination) -> Result<Self, Malformed> {
        Ok(Self {
            addresses: required(destination.addresses, "addresses")?,
            cost: NonZeroU32::new(destination.cost).ok_or_else(|| Malformed::absent("cost"))?,
            neighbor: required(destination.neighbor, "neighbor")?,
            port: port_name("port", &destination.port)?,
            held_down: destination.held_down,
        })
    }
}

impl From<Destination> for v1::flexnet::Destination {
    fn from(destination: Destination) -> Self {
        Self {
            addresses: Some(destination.addresses.into()),
            cost: destination.cost.get(),
            neighbor: Some(destination.neighbor.into()),
            port: destination.port.into(),
            held_down: destination.held_down,
        }
    }
}
