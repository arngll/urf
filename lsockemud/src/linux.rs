// SPDX-License-Identifier: ISC

use std::io;
use std::num::NonZeroU32;
use std::time::Duration;

use packet_api::v1::ErrorReason;
use rax25_wire::ioctl;
use rustix::io::Errno;
use urf::interface;
use urf::packet::calls::Cause;
use urf::packet::wire::{Bounded, Local};
use urf::packet::{Calls, Closed, Error, status};
use urf::station;
use urf::station::codec::WireId;

use crate::config::{Address, Addressing};

pub(crate) mod ax25;
pub(crate) mod netrom;
pub(crate) mod option;
pub(crate) mod packet;
pub(crate) mod proc;
pub(crate) mod rose;

const NAME_SIZE: usize = libc::IFNAMSIZ;
const UNION: usize = NAME_SIZE;
const SA_DATA: usize = UNION + size_of::<libc::sa_family_t>();
const AX25_ADDRESS: usize = size_of::<ioctl::ax25::Address>();
const ROSE_ADDRESS: usize = size_of::<ioctl::rose::Address>();
const RESERVED_SSID_BITS: u8 = 0x60;

const UP_AND_RUNNING: i16 = (libc::IFF_UP | libc::IFF_RUNNING) as i16;
const KISS_FLAGS: i16 = (libc::IFF_BROADCAST | libc::IFF_MULTICAST) as i16;
const NETROM_FLAGS: i16 = libc::IFF_NOARP as i16;
const ROSE_FLAGS: i16 = libc::IFF_NOARP as i16;

const INT: usize = size_of::<libc::c_int>();
const SOMAXCONN: u32 = 4096;

const AX25_MTU: u32 = 256;
const NETROM_MTU: u32 = 236;
const ROSE_MTU: u32 = 249;

const MINUTE: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ioctl {
    HardwareAddress,
    Flags,
    Index,
    Name,
    Mtu,
    SetAddress,
    SetHardwareAddress,
    SetMtu,
    SetFlags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ifreq([u8; Ifreq::SIZE]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OptionLength(usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Backlog(Bounded<0, SOMAXCONN>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Queue {
    Room,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seconds(NonZeroU32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Minutes(u32);

impl Ioctl {
    pub(crate) fn read(request: u64) -> Result<Self, Errno> {
        match request {
            libc::SIOCGIFHWADDR => Ok(Self::HardwareAddress),
            libc::SIOCGIFFLAGS => Ok(Self::Flags),
            libc::SIOCGIFINDEX => Ok(Self::Index),
            libc::SIOCGIFNAME => Ok(Self::Name),
            libc::SIOCGIFMTU => Ok(Self::Mtu),
            libc::SIOCSIFADDR => Ok(Self::SetAddress),
            libc::SIOCSIFHWADDR => Ok(Self::SetHardwareAddress),
            libc::SIOCSIFMTU => Ok(Self::SetMtu),
            libc::SIOCSIFFLAGS => Ok(Self::SetFlags),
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

    pub(crate) fn listed(name: &interface::Name) -> Self {
        let inet = libc::AF_INET as libc::sa_family_t;
        Self([0; Self::SIZE]).with_name(name).with_sockaddr(inet, &[])
    }

    pub(crate) fn name(&self) -> &[u8] {
        let name = &self.0[..NAME_SIZE - 1];
        let end = name.iter().position(|&octet| octet == 0 || octet == b':').unwrap_or(name.len());
        &name[..end]
    }

    pub(crate) fn index(&self) -> u32 {
        u32::from_ne_bytes(self.union_int())
    }

    pub(crate) fn mtu(&self) -> Result<u32, Errno> {
        u32::try_from(i32::from_ne_bytes(self.union_int())).map_err(|_| Errno::INVAL)
    }

    pub(crate) fn hardware_address(&self) -> Option<Address> {
        let family = libc::sa_family_t::from_ne_bytes([self.0[UNION], self.0[UNION + 1]]);
        match family {
            libc::ARPHRD_AX25 => self.address().map(Address::Ax25),
            libc::ARPHRD_NETROM => self.address().map(Address::Netrom),
            libc::ARPHRD_ROSE => {
                let digits = self.0[SA_DATA..SA_DATA + ROSE_ADDRESS].try_into().ok()?;
                urf::rose::Address::from_bytes(digits).ok().map(Address::Rose)
            }
            _ => None,
        }
    }

    pub(crate) fn flags(&self) -> i16 {
        i16::from_ne_bytes([self.0[UNION], self.0[UNION + 1]])
    }

    pub(crate) fn with_hardware_address(self, address: Address) -> Self {
        match address {
            Address::Ax25(id) => self.with_sockaddr(libc::ARPHRD_AX25, &hardware_address(id)),
            Address::Netrom(id) => self.with_sockaddr(libc::ARPHRD_NETROM, &hardware_address(id)),
            Address::Rose(address) => self.with_sockaddr(libc::ARPHRD_ROSE, address.as_bytes()),
        }
    }

    pub(crate) fn with_flags(self, flags: i16) -> Self {
        self.with_bytes_at(UNION, &flags.to_ne_bytes())
    }

    pub(crate) fn with_index(self, index: u32) -> Self {
        self.with_bytes_at(UNION, &index.to_ne_bytes())
    }

    pub(crate) fn with_name(self, name: &interface::Name) -> Self {
        let name = name.as_str().as_bytes();
        self.with_bytes_at(0, name).with_bytes_at(name.len(), &[0])
    }

    pub(crate) fn with_mtu(self, mtu: u32) -> Self {
        self.with_bytes_at(UNION, &mtu.to_ne_bytes())
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    fn with_sockaddr(self, family: libc::sa_family_t, data: &[u8]) -> Self {
        self.with_bytes_at(UNION, &family.to_ne_bytes()).with_bytes_at(SA_DATA, data)
    }

    fn union_int(&self) -> [u8; INT] {
        [self.0[UNION], self.0[UNION + 1], self.0[UNION + 2], self.0[UNION + 3]]
    }

    fn address(&self) -> Option<station::Id> {
        let octets = self.0[SA_DATA..SA_DATA + AX25_ADDRESS].try_into().ok()?;
        ax25::address(octets).ok()
    }

    fn with_bytes_at(mut self, at: usize, octets: &[u8]) -> Self {
        self.0[at..at + octets.len()].copy_from_slice(octets);
        self
    }
}

impl OptionLength {
    pub(crate) fn new(length: u32) -> Result<Self, Errno> {
        if length.cast_signed() < 0 {
            return Err(Errno::INVAL);
        }
        Ok(Self(length as usize))
    }

    pub(crate) fn ax25(length: u32) -> Result<Self, Errno> {
        if length.cast_signed() < 1 {
            return Err(Errno::FAULT);
        }
        Ok(Self(length as usize))
    }

    pub(crate) fn encode_int(self, value: i32) -> Vec<u8> {
        value.to_ne_bytes()[..self.0.min(INT)].to_vec()
    }
}

impl Backlog {
    const MAX: Bounded<0, SOMAXCONN> = Bounded::new(SOMAXCONN).unwrap();

    pub(crate) fn new(given: i32) -> Self {
        Self(Bounded::new(given.cast_unsigned()).unwrap_or(Self::MAX))
    }

    pub(crate) fn queue(self, waiting: u32) -> Queue {
        if waiting > self.0.get() { Queue::Full } else { Queue::Room }
    }
}

impl Seconds {
    fn new(int: u32) -> Option<Self> {
        NonZeroU32::new(int).map(Self)
    }

    fn duration(self) -> Duration {
        Duration::from_secs(u64::from(self.0.get()))
    }
}

impl Minutes {
    fn duration(self) -> Option<Duration> {
        let seconds = u64::from(self.0) * MINUTE;
        (seconds > 0).then(|| Duration::from_secs(seconds))
    }
}

fn seconds_left(timer: Option<Duration>) -> u32 {
    timer.map_or(0, |left| u32::try_from(left.as_secs()).unwrap_or(u32::MAX))
}

fn minutes_left(timer: Option<Duration>) -> u32 {
    timer.map_or(0, |left| u32::try_from(left.as_secs() / MINUTE).unwrap_or(u32::MAX))
}

fn retries(tries: u32) -> u32 {
    tries.saturating_sub(1)
}

fn option_int(value: &[u8]) -> Result<u32, Errno> {
    let int = value.first_chunk::<INT>().ok_or(Errno::INVAL)?;
    Ok(u32::from_ne_bytes(*int))
}

fn u32_at<const SIZE: usize>(octets: &[u8; SIZE], at: usize) -> u32 {
    let mut int = [0; INT];
    int.copy_from_slice(&octets[at..at + INT]);
    u32::from_ne_bytes(int)
}

fn ax25_address(id: station::Id) -> [u8; 7] {
    WireId::new(id, false).encode(false)
}

fn hardware_address(id: station::Id) -> [u8; 7] {
    let mut octets = ax25_address(id);
    octets[AX25_ADDRESS - 1] &= !RESERVED_SSID_BITS;
    octets
}

pub(crate) fn flags(addressing: &Addressing, state: State) -> i16 {
    let own = match addressing {
        Addressing::Ax25 { .. } => KISS_FLAGS,
        Addressing::Netrom { .. } => NETROM_FLAGS,
        Addressing::Rose { .. } => ROSE_FLAGS,
    };
    match state {
        State::Up => own | UP_AND_RUNNING,
        State::Down => own,
    }
}

pub(crate) fn mtu(addressing: &Addressing) -> u32 {
    match addressing {
        Addressing::Ax25 { .. } => AX25_MTU,
        Addressing::Netrom { .. } => NETROM_MTU,
        Addressing::Rose { .. } => ROSE_MTU,
    }
}

pub(crate) fn net_dev_line(name: &interface::Name) -> String {
    format!(
        "{name:>6}: {0:>7} {0:>7} {0:>4} {0:>4} {0:>4} {0:>5} {0:>10} {0:>9} \
         {0:>8} {0:>7} {0:>4} {0:>4} {0:>4} {0:>5} {0:>7} {0:>10}\n",
        0
    )
}

pub(crate) fn errno_of_local(reason: Local) -> Errno {
    match reason {
        Local::NoRoute => Errno::HOSTUNREACH,
        Local::NoRoom => Errno::NOBUFS,
        Local::AlreadyLinked => Errno::ADDRINUSE,
        Local::Abandoned | Local::EndpointClosed | Local::Aborted | Local::Unknown => {
            Errno::CONNABORTED
        }
        Local::Unanswered | Local::Idle => Errno::TIMEDOUT,
        Local::OwnerGone | Local::Stopping => Errno::NETDOWN,
        Local::PortDown => Errno::NETUNREACH,
    }
}

pub(crate) fn pending_error_of_local(reason: Local) -> Option<Errno> {
    match reason {
        Local::Idle => None,
        Local::NoRoute
        | Local::NoRoom
        | Local::AlreadyLinked
        | Local::Abandoned
        | Local::Unanswered
        | Local::EndpointClosed
        | Local::Aborted
        | Local::OwnerGone
        | Local::PortDown
        | Local::Stopping
        | Local::Unknown => Some(errno_of_local(reason)),
    }
}

pub(crate) fn pending_error<P: Calls>(
    closed: &Closed<P>,
    protocol: impl FnOnce(&P::Ended) -> Option<Errno>,
) -> Option<Errno> {
    match closed {
        Closed::Ended(Cause::Protocol(ended)) => protocol(ended),
        Closed::Ended(Cause::Local(reason)) => pending_error_of_local(*reason),
        Closed::Gone(_) => Some(Errno::NETDOWN),
    }
}

pub(crate) fn errno_of_io(why: &io::Error) -> Errno {
    Errno::from_io_error(why).unwrap_or(Errno::IO)
}

pub(crate) fn errno_of(why: &Error) -> Errno {
    match why {
        Error::Refused(refused) => status::reason(refused).map_or(Errno::IO, errno_of_reason),
        Error::TooLong { .. } => Errno::MSGSIZE,
        Error::Malformed(_) => Errno::PROTO,
        Error::Gone(_) => Errno::NETDOWN,
    }
}

fn errno_of_reason(reason: ErrorReason) -> Errno {
    use ErrorReason as R;
    match reason {
        R::Malformed | R::NotLive => Errno::INVAL,
        R::Unspecified
        | R::NotAttachedFirst
        | R::AlreadyOpen
        | R::NoDescriptorSocket
        | R::ConfigurationChanged => Errno::PROTO,
        R::NoSuchPort | R::SourceNotBound | R::AddressNotAvailable => Errno::ADDRNOTAVAIL,
        R::InUse | R::AliasInUse => Errno::ADDRINUSE,
        R::NotRegistered | R::StaleInstance | R::NotConfigured | R::Stopping => Errno::NETDOWN,
        R::UnknownDescriptor | R::Ended => Errno::NOTCONN,
        R::NeighborNotFound | R::RouteNotFound => Errno::HOSTUNREACH,
        R::ModeNotOffered | R::ProtocolNotOffered => Errno::OPNOTSUPP,
        R::NoRoom => Errno::NOBUFS,
        R::TooLong => Errno::MSGSIZE,
        R::NeighborInUse => Errno::BUSY,
    }
}

#[cfg(test)]
mod tests;
