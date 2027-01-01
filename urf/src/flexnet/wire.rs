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
    pub relaxed: bool,
}

pub type Neighbors = BTreeMap<Id, Neighbor>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub addresses: Addresses,
    pub neighbors: Neighbors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotANeighbor {
    #[error("listed twice")]
    Twice,
    #[error("in the node's own range")]
    OwnAddress,
}

impl Node {
    pub fn new(addresses: Addresses) -> Self {
        Self { addresses, neighbors: Neighbors::new() }
    }

    pub fn add_neighbor(&mut self, address: Id, neighbor: Neighbor) -> Result<(), NotANeighbor> {
        if self.addresses.contains(address) {
            return Err(NotANeighbor::OwnAddress);
        }
        match self.neighbors.insert(address, neighbor) {
            None => Ok(()),
            Some(_) => Err(NotANeighbor::Twice),
        }
    }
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

fn neighbor(listed: v1::flexnet::Neighbor) -> Result<(Id, Neighbor), Malformed> {
    let address = required(listed.address, "address")?;
    let port = port_name("port", &listed.port)?;
    Ok((address, Neighbor { port, passive: listed.passive, relaxed: listed.relaxed }))
}

impl TryFrom<v1::flexnet::Node> for Node {
    type Error = Malformed;

    fn try_from(wire: v1::flexnet::Node) -> Result<Self, Malformed> {
        let mut node = Self::new(required(wire.addresses, "addresses")?);
        for (at, listed) in wire.neighbors.into_iter().enumerate() {
            let within = |why: Malformed| why.within(&format!("neighbors[{at}]"));
            let (address, neighbor) = neighbor(listed).map_err(within)?;
            node.add_neighbor(address, neighbor)
                .map_err(|why| within(Malformed::new("address", format!("{address} is {why}"))))?;
        }
        Ok(node)
    }
}

impl From<Node> for v1::flexnet::Node {
    fn from(node: Node) -> Self {
        let neighbors = node.neighbors.into_iter().map(|(address, neighbor)| {
            let Neighbor { port, passive, relaxed } = neighbor;
            v1::flexnet::Neighbor {
                address: Some(address.into()),
                port: port.into(),
                passive,
                relaxed,
            }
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
