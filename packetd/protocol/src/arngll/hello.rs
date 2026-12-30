// SPDX-License-Identifier: ISC

use std::cmp::Ordering;

use urf::arngll::{Address, HamAddr};

use super::beacon::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub priority: u8,
    pub address: Address,
}

impl Ord for Identity {
    fn cmp(&self, other: &Self) -> Ordering {
        let address = |identity: &Self| identity.address.ham_addr().chunks();
        self.priority.cmp(&other.priority).then_with(|| address(self).cmp(&address(other)))
    }
}

impl PartialOrd for Identity {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub root: Identity,
    pub switches_to_root: u8,
    pub priority: u8,
    pub port: u16,
}

impl Hello {
    pub(super) const COMMAND: u8 = 128;
    const LENGTH: usize = 13;

    pub fn is_said_by(payload: &[u8]) -> bool {
        payload.first() == Some(&Self::COMMAND)
    }

    pub(super) fn parse(payload: &[u8]) -> Result<Self, Error> {
        let octets: &[u8; Self::LENGTH] =
            payload.try_into().map_err(|_| Error::HelloLength(payload.len()))?;
        let [root_priority, root @ .., switches_to_root, priority, port_high, port_low] = octets;
        let root = HamAddr::parse(root).ok().and_then(Address::of).ok_or(Error::HelloRoot)?;
        Ok(Self {
            root: Identity { priority: *root_priority, address: root },
            switches_to_root: *switches_to_root,
            priority: *priority,
            port: u16::from_be_bytes([*port_high, *port_low]),
        })
    }

    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LENGTH);
        out.push(self.root.priority);
        out.extend(self.root.address.ham_addr().chunks().map(u16::to_be_bytes).as_flattened());
        out.push(self.switches_to_root);
        out.push(self.priority);
        out.extend(self.port.to_be_bytes());
        out
    }
}

#[cfg(test)]
mod tests;
