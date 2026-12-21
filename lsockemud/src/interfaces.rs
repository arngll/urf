// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::{Mutex, PoisonError};

use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketType, netdevice};
use urf::types::port;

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
    pub(crate) name: config::Name,
    pub(crate) addressing: Addressing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interfaces(Vec<Interface>);

#[derive(Debug, Default)]
pub(crate) struct Mtus(Mutex<HashMap<Index, u32>>);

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
}

impl Interface {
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

impl Mtus {
    pub(crate) fn of(&self, interface: &Interface) -> u32 {
        let set =
            self.0.lock().unwrap_or_else(PoisonError::into_inner).get(&interface.index).copied();
        set.unwrap_or_else(|| linux::mtu(&interface.addressing))
    }

    pub(crate) fn set(
        &self,
        interface: &Interface,
        ifreq: &Ifreq,
        privilege: Privilege,
    ) -> Result<(), Errno> {
        privilege.admitted()?;
        let mtu = ifreq.mtu()?;
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(interface.index, mtu);
        Ok(())
    }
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
