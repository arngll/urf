// SPDX-License-Identifier: ISC

use rustix::io::Errno;
use urf::codec::station::WireId;
use urf::types::station;
use urf::wire::Bounded;

use crate::config::{self, Address, Link};

#[cfg_attr(not(test), expect(dead_code))]
pub(crate) mod ax25;
pub(crate) mod frame;
pub(crate) mod packet;

const NAME_SIZE: usize = libc::IFNAMSIZ;
const UNION: usize = NAME_SIZE;
const SA_DATA: usize = UNION + size_of::<libc::sa_family_t>();

const UP_AND_RUNNING: i16 = (libc::IFF_UP | libc::IFF_RUNNING) as i16;
const KISS_FLAGS: i16 = (libc::IFF_BROADCAST | libc::IFF_MULTICAST) as i16;
const NETROM_FLAGS: i16 = libc::IFF_NOARP as i16;
const ROSE_FLAGS: i16 = libc::IFF_NOARP as i16;

const INT: usize = size_of::<libc::c_int>();
const SOMAXCONN: u32 = 4096;

const AX25_MTU: i32 = 256;
const NETROM_MTU: i32 = 236;
const ROSE_MTU: i32 = 249;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ioctl {
    HardwareAddress,
    Flags,
    Index,
    Name,
    Mtu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ifreq([u8; Ifreq::SIZE]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SocketLength(usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Backlog(Bounded<0, SOMAXCONN>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Queue {
    Room,
    Full,
}

impl Ioctl {
    pub(crate) fn read(request: u64) -> Result<Self, Errno> {
        match request {
            libc::SIOCGIFHWADDR => Ok(Self::HardwareAddress),
            libc::SIOCGIFFLAGS => Ok(Self::Flags),
            libc::SIOCGIFINDEX => Ok(Self::Index),
            libc::SIOCGIFNAME => Ok(Self::Name),
            libc::SIOCGIFMTU => Ok(Self::Mtu),
            _ => Err(Errno::NOTTY),
        }
    }
}

impl Ifreq {
    pub(crate) const SIZE: usize = size_of::<libc::ifreq>();

    pub(crate) fn read(argument: &[u8]) -> Result<Self, Errno> {
        let mut octets: [u8; Self::SIZE] = argument.try_into().map_err(|_| Errno::INVAL)?;
        octets[NAME_SIZE - 1] = 0;
        Ok(Self(octets))
    }

    pub(crate) fn name(&self) -> &[u8] {
        let name = &self.0[..NAME_SIZE - 1];
        let end = name.iter().position(|&octet| octet == 0 || octet == b':').unwrap_or(name.len());
        &name[..end]
    }

    pub(crate) fn index(&self) -> u32 {
        let index = [self.0[UNION], self.0[UNION + 1], self.0[UNION + 2], self.0[UNION + 3]];
        u32::from_ne_bytes(index)
    }

    pub(crate) fn with_hardware_address(self, address: Address) -> Self {
        match address {
            Address::Ax25(id) => self.with_sockaddr(libc::ARPHRD_AX25, &ax25_address(id)),
            Address::Netrom(id) => self.with_sockaddr(libc::ARPHRD_NETROM, &ax25_address(id)),
            Address::Rose(address) => self.with_sockaddr(libc::ARPHRD_ROSE, address.as_bytes()),
        }
    }

    pub(crate) fn with_flags(self, flags: i16) -> Self {
        self.written(UNION, &flags.to_ne_bytes())
    }

    pub(crate) fn with_index(self, index: u32) -> Self {
        self.written(UNION, &index.to_ne_bytes())
    }

    pub(crate) fn with_name(self, name: &config::Name) -> Self {
        let name = name.as_str().as_bytes();
        self.written(0, name).written(name.len(), &[0])
    }

    pub(crate) fn with_mtu(self, mtu: i32) -> Self {
        self.written(UNION, &mtu.to_ne_bytes())
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    fn with_sockaddr(self, family: libc::sa_family_t, data: &[u8]) -> Self {
        self.written(UNION, &family.to_ne_bytes()).written(SA_DATA, data)
    }

    fn written(mut self, at: usize, octets: &[u8]) -> Self {
        self.0[at..at + octets.len()].copy_from_slice(octets);
        self
    }
}

impl SocketLength {
    pub(crate) fn new(length: u32) -> Result<Self, Errno> {
        if length.cast_signed() < 0 {
            return Err(Errno::INVAL);
        }
        Ok(Self((length as usize).min(INT)))
    }

    pub(crate) fn int(self, value: i32) -> Vec<u8> {
        value.to_ne_bytes()[..self.0].to_vec()
    }
}

impl Backlog {
    const MOST: Bounded<0, SOMAXCONN> = Bounded::new(SOMAXCONN).unwrap();

    pub(crate) fn new(given: i32) -> Self {
        Self(Bounded::new(given.cast_unsigned()).unwrap_or(Self::MOST))
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn queue(self, waiting: u32) -> Queue {
        if waiting > self.0.get() { Queue::Full } else { Queue::Room }
    }
}

fn ax25_address(id: station::Id) -> [u8; 7] {
    WireId::new(id, false).encode(false)
}

pub(crate) fn flags(link: &Link, state: State) -> i16 {
    let own = match link {
        Link::Ax25 { .. } => KISS_FLAGS,
        Link::Netrom { .. } => NETROM_FLAGS,
        Link::Rose { .. } => ROSE_FLAGS,
    };
    match state {
        State::Up => own | UP_AND_RUNNING,
        State::Down => own,
    }
}

pub(crate) fn mtu(link: &Link) -> i32 {
    match link {
        Link::Ax25 { .. } => AX25_MTU,
        Link::Netrom { .. } => NETROM_MTU,
        Link::Rose { .. } => ROSE_MTU,
    }
}

pub(crate) fn net_dev_line(name: &config::Name) -> String {
    format!(
        "{name:>6}: {0:>7} {0:>7} {0:>4} {0:>4} {0:>4} {0:>5} {0:>10} {0:>9} \
         {0:>8} {0:>7} {0:>4} {0:>4} {0:>4} {0:>5} {0:>7} {0:>10}\n",
        0
    )
}

#[cfg(test)]
mod tests;
