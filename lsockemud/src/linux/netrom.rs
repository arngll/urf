// SPDX-License-Identifier: ISC

use std::mem::offset_of;
use std::num::NonZeroU32;

use rax25_wire::ioctl;
use rax25_wire::ioctl::netrom::SIOCNRDECOBS;
use rustix::io::Errno;
use urf::ax25::wire::Path;
use urf::netrom::routing::Quality;
use urf::netrom::wire::{CallStatus, Ended, IDLE_MOST, NotConnected, Setting, TIMER_MOST};
use urf::packet;
use urf::packet::calls::{Cause, Netrom};
use urf::packet::wire::{Bounded, Local};
use urf::station;

use super::ax25::{self, ADDRESS, CALL, Device, FULL, NDIGIS, SOCKADDR, address_at, digipeaters};
use super::option::Named;
use super::{
    INT, Minutes, OptionLength, Seconds, ax25_address, errno_of, errno_of_local, minutes_left,
    option_int, retries, seconds_left, u32_at,
};

pub(crate) const SOL_NETROM: i32 = 259;

const AF_NETROM: u16 = libc::AF_NETROM as u16;
const USER: usize = 1;

const NETROM_T1: i32 = 1;
const NETROM_T2: i32 = 2;
const NETROM_N2: i32 = 3;
const NETROM_T4: i32 = 6;
const NETROM_IDLE: i32 = 7;

const DEFAULT_T1: Seconds = Seconds(NonZeroU32::new(120).unwrap());
const DEFAULT_T2: Seconds = Seconds(NonZeroU32::new(5).unwrap());
const DEFAULT_N2: Bounded<1, 31> = Bounded::new(3).unwrap();
const DEFAULT_T4: Seconds = Seconds(NonZeroU32::new(180).unwrap());
const DEFAULT_IDLE: Minutes = Minutes(0);
pub(crate) const DEFAULT_WINDOW: u32 = 4;

const NETROM_NEIGH: i32 = 0;
const NETROM_NODE: i32 = 1;
const ROUTE_KIND: usize = offset_of!(ioctl::netrom::Route, kind);
const ROUTE_CALLSIGN: usize = offset_of!(ioctl::netrom::Route, callsign);
const ROUTE_DEVICE: usize = offset_of!(ioctl::netrom::Route, device);
const ROUTE_QUALITY: usize = offset_of!(ioctl::netrom::Route, quality);
const ROUTE_NDIGIS: usize = offset_of!(ioctl::netrom::Route, ndigis);
const ROUTE_DIGIPEATERS: usize = offset_of!(ioctl::netrom::Route, digipeaters);
const ROUTE_STRUCT: usize = size_of::<ioctl::netrom::Route>();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sockaddr {
    call: station::Id,
    digipeater: Option<station::Id>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Running {
    pub(crate) retries: u32,
    pub(crate) t1: u32,
    pub(crate) t2: u32,
    pub(crate) t4: u32,
    pub(crate) idle: u32,
}

impl From<CallStatus> for Running {
    fn from(status: CallStatus) -> Self {
        Self {
            retries: retries(status.tries),
            t1: seconds_left(status.t1_left),
            t2: seconds_left(status.t2_left),
            t4: seconds_left(status.busy_left),
            idle: minutes_left(status.idle_left),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CircuitState {
    Disconnected = 0,
    AwaitingConnection = 1,
    AwaitingRelease = 2,
    Connected = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SockoptName {
    T1,
    T2,
    N2,
    T4,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sockopt {
    Circuit(CircuitOption),
    T2(Seconds),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CircuitOption {
    T1(Seconds),
    N2(Bounded<1, 31>),
    T4(Seconds),
    Idle(Minutes),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdminName {
    AddRoute,
    DeleteRoute,
    DecrementObsolescence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Admin {
    AddRoute { device: Device, route: Route<Neighbor> },
    DeleteRoute { device: Device, route: Route<station::Id> },
    DecrementObsolescence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route<N> {
    Neighbor(N),
    Node,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub(crate) address: station::Id,
    pub(crate) quality: Quality,
    pub(crate) digipeaters: Path,
}

impl Sockaddr {
    pub(crate) fn name(address: station::Id) -> Self {
        Self { call: address, digipeater: None }
    }

    pub(crate) fn peer(user: station::Id, node: station::Id) -> Self {
        Self { call: user, digipeater: Some(node) }
    }

    pub(crate) fn call(&self) -> station::Id {
        self.call
    }

    pub(crate) fn digipeater(&self) -> Option<station::Id> {
        self.digipeater
    }

    pub(crate) fn read(octets: &[u8]) -> Result<Self, Errno> {
        if !(SOCKADDR..=FULL).contains(&octets.len()) {
            return Err(Errno::INVAL);
        }
        let ndigis = usize::try_from(ndigis(octets)).map_err(|_| Errno::INVAL)?;
        if octets.len() < SOCKADDR + ndigis * ADDRESS {
            return Err(Errno::INVAL);
        }
        let call = call(octets)?;
        let digipeater = match ndigis {
            USER => Some(address_at(octets, SOCKADDR)?),
            _ => None,
        };
        Ok(Self { call, digipeater })
    }

    pub(crate) fn called(octets: &[u8]) -> Result<station::Id, Errno> {
        if octets.len() != SOCKADDR && octets.len() != FULL {
            return Err(Errno::INVAL);
        }
        call(octets)
    }

    pub(crate) fn write(&self) -> Vec<u8> {
        let call = ax25_address(self.call);
        match self.digipeater {
            Some(node) => {
                ax25::full_sockaddr(AF_NETROM, call, [ax25_address(node)].into_iter()).to_vec()
            }
            None => ax25::full_sockaddr(AF_NETROM, call, [].into_iter())[..SOCKADDR].to_vec(),
        }
    }
}

pub(crate) fn unbound_name() -> [u8; SOCKADDR] {
    let mut name = [0; SOCKADDR];
    name[..CALL].copy_from_slice(&AF_NETROM.to_ne_bytes());
    name
}

fn ndigis(octets: &[u8]) -> i32 {
    let mut ndigis = [0; INT];
    ndigis.copy_from_slice(&octets[NDIGIS..SOCKADDR]);
    i32::from_ne_bytes(ndigis)
}

fn call(octets: &[u8]) -> Result<station::Id, Errno> {
    if u16::from_ne_bytes([octets[0], octets[1]]) != AF_NETROM {
        return Err(Errno::INVAL);
    }
    address_at(octets, CALL)
}

impl AdminName {
    pub(crate) fn read(request: u64) -> Result<Self, Errno> {
        match request {
            libc::SIOCADDRT => Ok(Self::AddRoute),
            libc::SIOCDELRT => Ok(Self::DeleteRoute),
            SIOCNRDECOBS => Ok(Self::DecrementObsolescence),
            _ => Err(Errno::INVAL),
        }
    }
}

impl Admin {
    pub(crate) fn read(name: AdminName, argument: &[u8]) -> Result<Self, Errno> {
        match name {
            AdminName::AddRoute => added_route(argument),
            AdminName::DeleteRoute => deleted_route(argument),
            AdminName::DecrementObsolescence => Ok(Self::DecrementObsolescence),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Neighbor,
    Node,
}

fn added_route(argument: &[u8]) -> Result<Admin, Errno> {
    let route: &[u8; ROUTE_STRUCT] = argument.try_into().map_err(|_| Errno::INVAL)?;
    let count = usize::try_from(u32_at(route, ROUTE_NDIGIS)).map_err(|_| Errno::INVAL)?;
    let digipeaters = digipeaters(&route[ROUTE_DIGIPEATERS..], count)?;
    let route = match kind(route)? {
        Kind::Neighbor => Route::Neighbor(neighbor(route, digipeaters)?),
        Kind::Node => Route::Node,
    };
    Ok(Admin::AddRoute { device: device(argument), route })
}

fn deleted_route(argument: &[u8]) -> Result<Admin, Errno> {
    let route: &[u8; ROUTE_STRUCT] = argument.try_into().map_err(|_| Errno::INVAL)?;
    let route = match kind(route)? {
        Kind::Neighbor => Route::Neighbor(address_at(route, ROUTE_CALLSIGN)?),
        Kind::Node => Route::Node,
    };
    Ok(Admin::DeleteRoute { device: device(argument), route })
}

fn kind(route: &[u8; ROUTE_STRUCT]) -> Result<Kind, Errno> {
    match u32_at(route, ROUTE_KIND).cast_signed() {
        NETROM_NEIGH => Ok(Kind::Neighbor),
        NETROM_NODE => Ok(Kind::Node),
        _ => Err(Errno::INVAL),
    }
}

fn neighbor(route: &[u8; ROUTE_STRUCT], digipeaters: Path) -> Result<Neighbor, Errno> {
    let quality = u8::try_from(u32_at(route, ROUTE_QUALITY)).ok().and_then(Quality::new);
    Ok(Neighbor {
        address: address_at(route, ROUTE_CALLSIGN)?,
        quality: quality.ok_or(Errno::INVAL)?,
        digipeaters,
    })
}

fn device(route: &[u8]) -> Device {
    Device::new(&route[ROUTE_DEVICE..ROUTE_DEVICE + libc::IFNAMSIZ])
}

impl SockoptName {
    pub(crate) fn read(number: i32) -> Result<Self, Errno> {
        match number {
            NETROM_T1 => Ok(Self::T1),
            NETROM_T2 => Ok(Self::T2),
            NETROM_N2 => Ok(Self::N2),
            NETROM_T4 => Ok(Self::T4),
            NETROM_IDLE => Ok(Self::Idle),
            _ => Err(Errno::NOPROTOOPT),
        }
    }
}

impl Sockopt {
    pub(crate) fn read(number: i32, value: &[u8]) -> Result<Self, Errno> {
        let int = option_int(value)?;
        let option = match SockoptName::read(number)? {
            SockoptName::T1 => Seconds::new(int).map(|t1| Self::Circuit(CircuitOption::T1(t1))),
            SockoptName::T2 => Seconds::new(int).map(Self::T2),
            SockoptName::N2 => Bounded::new(int).map(|n2| Self::Circuit(CircuitOption::N2(n2))),
            SockoptName::T4 => Seconds::new(int).map(|t4| Self::Circuit(CircuitOption::T4(t4))),
            SockoptName::Idle => Some(Self::Circuit(CircuitOption::Idle(Minutes(int)))),
        };
        option.ok_or(Errno::INVAL)
    }

    pub(crate) fn write(self, length: OptionLength) -> Vec<u8> {
        length.encode_int(self.int().cast_signed())
    }

    pub(crate) fn int(self) -> u32 {
        match self {
            Self::Circuit(CircuitOption::T1(seconds) | CircuitOption::T4(seconds))
            | Self::T2(seconds) => seconds.0.get(),
            Self::Circuit(CircuitOption::N2(n2)) => n2.get(),
            Self::Circuit(CircuitOption::Idle(minutes)) => minutes.0,
        }
    }
}

impl Named for Sockopt {
    type Name = SockoptName;

    fn name(self) -> SockoptName {
        match self {
            Self::Circuit(CircuitOption::T1(_)) => SockoptName::T1,
            Self::T2(_) => SockoptName::T2,
            Self::Circuit(CircuitOption::N2(_)) => SockoptName::N2,
            Self::Circuit(CircuitOption::T4(_)) => SockoptName::T4,
            Self::Circuit(CircuitOption::Idle(_)) => SockoptName::Idle,
        }
    }

    fn default_of(name: SockoptName) -> Self {
        match name {
            SockoptName::T1 => Self::Circuit(CircuitOption::T1(DEFAULT_T1)),
            SockoptName::T2 => Self::T2(DEFAULT_T2),
            SockoptName::N2 => Self::Circuit(CircuitOption::N2(DEFAULT_N2)),
            SockoptName::T4 => Self::Circuit(CircuitOption::T4(DEFAULT_T4)),
            SockoptName::Idle => Self::Circuit(CircuitOption::Idle(DEFAULT_IDLE)),
        }
    }
}

impl CircuitOption {
    pub(crate) fn setting(self) -> Setting {
        match self {
            Self::T1(seconds) => Setting::T1(seconds.duration().min(TIMER_MOST)),
            Self::N2(n2) => Setting::N2(n2),
            Self::T4(seconds) => Setting::Busy(seconds.duration().min(TIMER_MOST)),
            Self::Idle(minutes) => {
                Setting::Idle(minutes.duration().map(|idle| idle.min(IDLE_MOST)))
            }
        }
    }
}

pub(crate) fn ended(reason: Ended) -> Option<Errno> {
    match reason {
        Ended::Disconnected | Ended::Shutdown => None,
        Ended::Reset | Ended::Unknown => Some(Errno::CONNRESET),
        Ended::TimedOut | Ended::ShutdownUnacknowledged => Some(Errno::TIMEDOUT),
    }
}

pub(crate) fn connect_failed(why: &packet::NotConnected<Netrom>) -> Errno {
    match why {
        packet::NotConnected::Failed(Cause::Protocol(reason)) => not_connected(*reason),
        packet::NotConnected::Failed(Cause::Local(Local::NoRoute)) => Errno::NETUNREACH,
        packet::NotConnected::Failed(Cause::Local(reason)) => errno_of_local(*reason),
        packet::NotConnected::Error(why) => errno_of(why),
    }
}

fn not_connected(reason: NotConnected) -> Errno {
    match reason {
        NotConnected::Refused | NotConnected::Unknown => Errno::CONNREFUSED,
        NotConnected::TimedOut => Errno::TIMEDOUT,
    }
}

#[cfg(test)]
mod tests;
