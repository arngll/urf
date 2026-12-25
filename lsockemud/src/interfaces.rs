// SPDX-License-Identifier: ISC

use std::fmt;
use std::io;

use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketType, netdevice};
use urf::rose;
use urf::station;
use urf::station::wire::Identity;
use urf::{interface, port};

use crate::config::{self, Address, Addressing};
use crate::linux::{self, Ifreq, Ioctl, State};
use crate::socket::Privilege;

const INDEX_BASE: u32 = 0x4158_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Index(u32);

impl Index {
    pub(crate) fn get(self) -> u32 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interface {
    pub(crate) index: Index,
    pub(crate) name: interface::Name,
    pub(crate) addressing: Addressing,
    pub(crate) mtu: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interfaces(Vec<Interface>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ports {
    OutOfReach,
    Listed(Vec<port::Name>),
}

impl Interfaces {
    pub(crate) fn new(configured: Vec<config::Interface>) -> Self {
        let numbered = configured.into_iter().zip(INDEX_BASE..);
        Self(
            numbered
                .map(|(interface, index)| Interface {
                    index: Index(index),
                    name: interface.name,
                    mtu: linux::mtu(&interface.addressing),
                    addressing: interface.addressing,
                })
                .collect(),
        )
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Interface> {
        self.0.iter()
    }

    pub(crate) fn by_name(&self, name: &str) -> Option<&Interface> {
        self.0.iter().find(|interface| interface.name.as_str() == name)
    }

    pub(crate) fn by_index(&self, index: u32) -> Option<&Interface> {
        self.0.iter().find(|interface| interface.index.get() == index)
    }

    pub(crate) fn set_mtu(&mut self, index: Index, mtu: u32) {
        for interface in self.0.iter_mut().filter(|interface| interface.index == index) {
            interface.mtu = mtu;
        }
    }

    pub(crate) fn for_ioctl(&self, ioctl: Ioctl, ifreq: &Ifreq) -> Option<&Interface> {
        match ioctl {
            Ioctl::Name => self.by_index(ifreq.index()),
            Ioctl::HardwareAddress
            | Ioctl::Flags
            | Ioctl::Index
            | Ioctl::Mtu
            | Ioctl::SetAddress
            | Ioctl::SetHardwareAddress
            | Ioctl::SetMtu
            | Ioctl::SetFlags => {
                str::from_utf8(ifreq.name()).ok().and_then(|name| self.by_name(name))
            }
        }
    }

    pub(crate) fn by_port(&self, port: &port::Name) -> Option<&Interface> {
        self.0
            .iter()
            .find(|interface| matches!(&interface.addressing, Addressing::Ax25 { port: on, .. } if on == port))
    }

    pub(crate) fn by_address(&self, address: Address) -> Option<&Interface> {
        self.0.iter().find(|interface| interface.addressing.address() == address)
    }

    pub(crate) fn shadowed(&self) -> io::Result<Option<&Interface>> {
        let probe = rustix::net::socket(AddressFamily::INET, SocketType::DGRAM, None)?;
        for interface in &self.0 {
            match netdevice::name_to_index(&probe, interface.name.as_str()) {
                Ok(_) => return Ok(Some(interface)),
                Err(Errno::NODEV) => {}
                Err(errno) => return Err(errno.into()),
            }
        }
        Ok(None)
    }

    pub(crate) fn need_the_stations_addresses(&self) -> bool {
        self.0.iter().any(|interface| match interface.addressing {
            Addressing::Netrom { .. } | Addressing::Rose { .. } => true,
            Addressing::Ax25 { .. } => false,
        })
    }

    pub(crate) fn elsewhere(&self, station: &Identity) -> Option<Elsewhere<'_>> {
        self.0.iter().find_map(|interface| interface.elsewhere(station))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Elsewhere<'a> {
    Netrom(&'a interface::Name, station::Id),
    Rose(&'a interface::Name, rose::Address),
}

impl fmt::Display for Elsewhere<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Netrom(name, address) => write!(
                f,
                "interface {name} has the NET/ROM address {address}, which is not one of the \
                 station's; add `address netrom \"{address}\"` to the `reserve` stanza of the \
                 station's configuration"
            ),
            Self::Rose(name, address) => write!(
                f,
                "interface {name} has the ROSE address {address}, which is not one of the \
                 station's; add `address rose \"{address}\"` to the `reserve` stanza of the \
                 station's configuration"
            ),
        }
    }
}

impl Interface {
    fn elsewhere(&self, station: &Identity) -> Option<Elsewhere<'_>> {
        match self.addressing {
            Addressing::Ax25 { .. } => None,
            Addressing::Netrom { id, .. } => {
                let node = station.netrom.as_ref();
                let here = node.is_some_and(|node| node.all_addresses().contains(id));
                (!here).then_some(Elsewhere::Netrom(&self.name, id))
            }
            Addressing::Rose { address, .. } => {
                let node = station.rose.as_ref();
                let here = node.is_some_and(|node| node.all_addresses().contains(address));
                (!here).then_some(Elsewhere::Rose(&self.name, address))
            }
        }
    }

    pub(crate) fn state(&self, ports: &Ports) -> State {
        match (ports, &self.addressing) {
            (Ports::OutOfReach, _) => State::Down,
            (Ports::Listed(listed), Addressing::Ax25 { port, .. }) if !listed.contains(port) => {
                State::Down
            }
            (Ports::Listed(_), _) => State::Up,
        }
    }
}

pub(crate) fn requested_mtu(ifreq: &Ifreq, privilege: Privilege) -> Result<u32, Errno> {
    privilege.require_privileged()?;
    ifreq.mtu()
}

impl fmt::Display for Index {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#x}", self.0)
    }
}

impl fmt::Display for Interface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.name, self.index, self.addressing)
    }
}

#[cfg(test)]
mod tests;
