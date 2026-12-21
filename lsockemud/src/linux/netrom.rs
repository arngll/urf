// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;

use rustix::io::Errno;
use urf::packet;
use urf::types::station;
use urf::wire::calls::{Cause, Netrom};
use urf::wire::netrom::{NotConnected, Setting};
use urf::wire::{Bounded, Local};

use super::ax25::{self, ADDRESS, CALL, FULL, NDIGIS, SOCKADDR};
use super::{Minutes, Seconds, SocketLength, ax25_address, error, local};

pub(crate) const SOL_NETROM: i32 = 259;

const AF_NETROM: u16 = libc::AF_NETROM as u16;
const USER: usize = 1;

const NETROM_T1: i32 = 1;
const NETROM_T2: i32 = 2;
const NETROM_N2: i32 = 3;
const NETROM_T4: i32 = 6;
const NETROM_IDLE: i32 = 7;

const INT: usize = size_of::<libc::c_int>();

const DEFAULT_T1: Seconds = Seconds(NonZeroU32::new(120).unwrap());
const DEFAULT_T2: Seconds = Seconds(NonZeroU32::new(5).unwrap());
const DEFAULT_N2: Bounded<1, 31> = Bounded::new(3).unwrap();
const DEFAULT_T4: Seconds = Seconds(NonZeroU32::new(180).unwrap());
const DEFAULT_IDLE: Minutes = Minutes(0);
pub(crate) const DEFAULT_WINDOW: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sockaddr {
    call: station::Id,
    digipeater: Option<station::Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CircuitState {
    Disconnected = 0,
    AwaitingConnection = 1,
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
    Circuit(Circuit),
    T2(Seconds),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Circuit {
    T1(Seconds),
    N2(Bounded<1, 31>),
    T4(Seconds),
    Idle(Minutes),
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
            Some(node) => ax25::full(AF_NETROM, call, [ax25_address(node)].into_iter()).to_vec(),
            None => ax25::full(AF_NETROM, call, [].into_iter())[..SOCKADDR].to_vec(),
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

fn address_at(octets: &[u8], at: usize) -> Result<station::Id, Errno> {
    let mut address = [0; ADDRESS];
    address.copy_from_slice(&octets[at..at + ADDRESS]);
    ax25::address(address)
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
        let int = value.first_chunk::<INT>().map(|int| u32::from_ne_bytes(*int));
        let int = int.ok_or(Errno::INVAL)?;
        let option = match SockoptName::read(number)? {
            SockoptName::T1 => Seconds::new(int).map(|t1| Self::Circuit(Circuit::T1(t1))),
            SockoptName::T2 => Seconds::new(int).map(Self::T2),
            SockoptName::N2 => Bounded::new(int).map(|n2| Self::Circuit(Circuit::N2(n2))),
            SockoptName::T4 => Seconds::new(int).map(|t4| Self::Circuit(Circuit::T4(t4))),
            SockoptName::Idle => Some(Self::Circuit(Circuit::Idle(Minutes(int)))),
        };
        option.ok_or(Errno::INVAL)
    }

    pub(crate) fn write(self, length: SocketLength) -> Vec<u8> {
        length.int(self.int().cast_signed())
    }

    pub(crate) fn int(self) -> u32 {
        match self {
            Self::Circuit(Circuit::T1(seconds) | Circuit::T4(seconds)) | Self::T2(seconds) => {
                seconds.0.get()
            }
            Self::Circuit(Circuit::N2(n2)) => n2.get(),
            Self::Circuit(Circuit::Idle(minutes)) => minutes.0,
        }
    }

    pub(crate) fn name(self) -> SockoptName {
        match self {
            Self::Circuit(Circuit::T1(_)) => SockoptName::T1,
            Self::T2(_) => SockoptName::T2,
            Self::Circuit(Circuit::N2(_)) => SockoptName::N2,
            Self::Circuit(Circuit::T4(_)) => SockoptName::T4,
            Self::Circuit(Circuit::Idle(_)) => SockoptName::Idle,
        }
    }

    pub(crate) fn default_of(name: SockoptName) -> Self {
        match name {
            SockoptName::T1 => Self::Circuit(Circuit::T1(DEFAULT_T1)),
            SockoptName::T2 => Self::T2(DEFAULT_T2),
            SockoptName::N2 => Self::Circuit(Circuit::N2(DEFAULT_N2)),
            SockoptName::T4 => Self::Circuit(Circuit::T4(DEFAULT_T4)),
            SockoptName::Idle => Self::Circuit(Circuit::Idle(DEFAULT_IDLE)),
        }
    }
}

impl Circuit {
    pub(crate) fn setting(self) -> Setting {
        match self {
            Self::T1(seconds) => Setting::T1(seconds.duration()),
            Self::N2(n2) => Setting::N2(n2),
            Self::T4(seconds) => Setting::Busy(seconds.duration()),
            Self::Idle(minutes) => Setting::Idle(minutes.duration()),
        }
    }
}

pub(crate) fn connect_failed(why: &packet::NotConnected<Netrom>) -> Errno {
    match why {
        packet::NotConnected::Failed(Cause::Protocol(reason)) => not_connected(*reason),
        packet::NotConnected::Failed(Cause::Local(Local::NoRoute)) => Errno::NETUNREACH,
        packet::NotConnected::Failed(Cause::Local(reason)) => local(*reason),
        packet::NotConnected::Error(why) => error(why),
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
