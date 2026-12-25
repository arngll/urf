// SPDX-License-Identifier: ISC

use std::mem::offset_of;
use std::num::NonZeroU32;

use rax25_wire::ioctl;
use rax25_wire::ioctl::rose::{
    MAX_DIGIS, SIOCRSACCEPT, SIOCRSCLRRT, SIOCRSGCAUSE, SIOCRSGFACILITIES, SIOCRSGL2CALL,
    SIOCRSSCAUSE, SIOCRSSL2CALL,
};
use rustix::io::Errno;
use urf::ax25::wire::Path as Digipeaters;
use urf::packet;
use urf::packet::calls::{Cause as Failure, Rose};
use urf::packet::wire::{Bounded, Local, Via};
use urf::rose::Address;
use urf::rose::wire::{CallState, Cause, IDLE_MOST, Party, Path, Setting, Station, TIMER_MOST};
use urf::station;

use super::ax25::{self, ADDRESS, Device, Slot, address_at, digipeaters};
use super::option::Named;
use super::{
    INT, Minutes, OptionLength, ROSE_ADDRESS, Seconds, ax25_address, errno_of, errno_of_local,
    option_int,
};

pub(crate) const SOL_ROSE: i32 = 260;

const AF_ROSE: u16 = libc::AF_ROSE as u16;
const FAMILY: usize = 2;
const CALL: usize = FAMILY + ROSE_ADDRESS;
const NDIGIS: usize = 16;
const DIGIPEATERS: usize = 20;
const SOCKADDR: usize = 28;
const FULL: usize = 64;
const SHORT_DIGIS: i32 = 1;

const ROSE_DEFER: i32 = 1;
const ROSE_T1: i32 = 2;
const ROSE_T2: i32 = 3;
const ROSE_T3: i32 = 4;
const ROSE_IDLE: i32 = 5;
const ROSE_QBITINCL: i32 = 6;
const ROSE_HOLDBACK: i32 = 7;

const ROUTE_ADDRESS: usize = offset_of!(ioctl::rose::Route, address);
const ROUTE_MASK: usize = offset_of!(ioctl::rose::Route, mask);
const ROUTE_NEIGHBOR: usize = offset_of!(ioctl::rose::Route, neighbor);
const ROUTE_DEVICE: usize = offset_of!(ioctl::rose::Route, device);
const ROUTE_NDIGIS: usize = offset_of!(ioctl::rose::Route, ndigis);
const ROUTE_DIGIPEATERS: usize = offset_of!(ioctl::rose::Route, digipeaters);
const ROUTE_STRUCT: usize = size_of::<ioctl::rose::Route>();

const SOURCE_ADDRESS: usize = offset_of!(ioctl::rose::Facilities, source_address);
const DEST_ADDRESS: usize = offset_of!(ioctl::rose::Facilities, dest_address);
const SOURCE_CALL: usize = offset_of!(ioctl::rose::Facilities, source_call);
const DEST_CALL: usize = offset_of!(ioctl::rose::Facilities, dest_call);
const SOURCE_NDIGIS: usize = offset_of!(ioctl::rose::Facilities, source_ndigis);
const DEST_NDIGIS: usize = offset_of!(ioctl::rose::Facilities, dest_ndigis);
const SOURCE_DIGIPEATERS: usize = offset_of!(ioctl::rose::Facilities, source_digipeaters);
const DEST_DIGIPEATERS: usize = offset_of!(ioctl::rose::Facilities, dest_digipeaters);
const RANDOM_NUMBER: usize = offset_of!(ioctl::rose::Facilities, random_number);
const FAIL_ADDRESS: usize = offset_of!(ioctl::rose::Facilities, fail_address);
const FAIL_CALL: usize = offset_of!(ioctl::rose::Facilities, fail_call);
const FACILITIES_STRUCT: usize = size_of::<ioctl::rose::Facilities>();

const DEFAULT_T1: Seconds = Seconds(NonZeroU32::new(200).unwrap());
const DEFAULT_T2: Seconds = Seconds(NonZeroU32::new(180).unwrap());
const DEFAULT_T3: Seconds = Seconds(NonZeroU32::new(180).unwrap());
const DEFAULT_IDLE: Minutes = Minutes(0);
const DEFAULT_HOLDBACK: Seconds = Seconds(NonZeroU32::new(5).unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sockaddr {
    address: Address,
    call: Slot,
    digipeaters: Vec<Slot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Facilities {
    pub(crate) local: Sockaddr,
    pub(crate) remote: Sockaddr,
    pub(crate) random_number: Option<u16>,
    pub(crate) failed_at: Option<Station>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SockoptName {
    Defer,
    T1,
    T2,
    T3,
    Idle,
    Qbitincl,
    Holdback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sockopt {
    Circuit(CircuitOption),
    Defer(Defer),
    Qbitincl(Qbitincl),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CircuitOption {
    T1(Seconds),
    T2(Seconds),
    T3(Seconds),
    Idle(Minutes),
    Holdback(Seconds),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Defer {
    #[default]
    Off = 0,
    On = 1,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Qbitincl {
    #[default]
    Off = 0,
    On = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CircuitState {
    Ready = 0,
    AwaitingCallAccepted = 1,
    AwaitingClearConfirmation = 2,
    DataTransfer = 3,
    AwaitingResetConfirmation = 4,
    DeferredCallAcceptance = 5,
}

impl From<CallState> for CircuitState {
    fn from(state: CallState) -> Self {
        match state {
            CallState::AwaitingCallAccepted => Self::AwaitingCallAccepted,
            CallState::DataTransfer => Self::DataTransfer,
            CallState::AwaitingClearConfirmation => Self::AwaitingClearConfirmation,
            CallState::AwaitingResetConfirmation => Self::AwaitingResetConfirmation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ioctl {
    GetCause,
    SetCause(Cause),
    SetL2Call(Slot),
    Accept,
    GetL2Call,
    GetFacilities,
    Admin(AdminName),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdminName {
    AddRoute,
    DeleteRoute,
    ClearRoutes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Admin {
    AddRoute { route: Route, digipeaters: Digipeaters },
    DeleteRoute(Route),
    ClearRoutes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) address: Address,
    pub(crate) digits: Bounded<0, 10>,
    pub(crate) neighbor: station::Id,
    pub(crate) device: Device,
}

fn slot(call: Option<station::Id>) -> Slot {
    call.map_or(Slot::Null, Slot::Address)
}

impl Sockaddr {
    pub(crate) fn new(party: Party, digipeaters: impl IntoIterator<Item = station::Id>) -> Self {
        let digipeaters = digipeaters.into_iter().map(Slot::Address).collect();
        Self { address: party.address, call: slot(party.ax25), digipeaters }
    }

    pub(crate) fn address(&self) -> Address {
        self.address
    }

    pub(crate) fn digipeaters(&self) -> &[Slot] {
        &self.digipeaters
    }

    pub(crate) fn station(&self) -> Option<Station> {
        match self.call {
            Slot::Address(ax25) => Some(Station { address: self.address, ax25 }),
            Slot::Null => None,
        }
    }

    pub(crate) fn called(&self) -> Option<station::Id> {
        self.station().map(|station| station.ax25)
    }

    pub(crate) fn with_call(self, call: station::Id) -> Self {
        Self { call: Slot::Address(call), ..self }
    }

    pub(crate) fn path(&self) -> Result<Path, Errno> {
        let hops = self.digipeaters.iter().map(|slot| match slot {
            Slot::Address(id) => Ok(*id),
            Slot::Null => Err(Errno::INVAL),
        });
        Via::new(hops.collect::<Result<_, _>>()?).map_err(|_| Errno::INVAL)
    }

    pub(crate) fn read(octets: &[u8]) -> Result<Self, Errno> {
        let count = count(octets)?;
        if u16::from_ne_bytes([octets[0], octets[1]]) != AF_ROSE {
            return Err(Errno::INVAL);
        }
        let address = rose_address_at(octets, FAMILY)?;
        let call = ax25::slot(callsign_at(octets, CALL))?;
        let slots = octets[DIGIPEATERS..].as_chunks::<ADDRESS>().0;
        let digipeaters = slots[..count].iter().map(|&slot| ax25::slot(slot));
        Ok(Self { address, call, digipeaters: digipeaters.collect::<Result<_, _>>()? })
    }

    pub(crate) fn write(&self) -> Vec<u8> {
        let mut octets = [0; FULL];
        octets[..FAMILY].copy_from_slice(&AF_ROSE.to_ne_bytes());
        octets[FAMILY..CALL].copy_from_slice(self.address.as_bytes());
        octets[CALL..CALL + ADDRESS].copy_from_slice(&self.call.octets());
        let count = self.digipeaters.len() as u32;
        octets[NDIGIS..DIGIPEATERS].copy_from_slice(&count.to_ne_bytes());
        write_digipeaters(&mut octets[DIGIPEATERS..], &self.digipeaters);
        octets.to_vec()
    }
}

fn write_digipeaters(octets: &mut [u8], digipeaters: &[Slot]) {
    let slots = octets.as_chunks_mut::<ADDRESS>().0;
    for (written, &digipeater) in slots.iter_mut().zip(digipeaters) {
        *written = digipeater.octets();
    }
}

impl Facilities {
    pub(crate) fn write(&self) -> [u8; FACILITIES_STRUCT] {
        let Self { local, remote, random_number, failed_at } = self;
        let mut octets = [0; FACILITIES_STRUCT];
        octets[SOURCE_ADDRESS..DEST_ADDRESS].copy_from_slice(local.address.as_bytes());
        octets[DEST_ADDRESS..SOURCE_CALL].copy_from_slice(remote.address.as_bytes());
        octets[SOURCE_CALL..DEST_CALL].copy_from_slice(&local.call.octets());
        octets[DEST_CALL..SOURCE_NDIGIS].copy_from_slice(&remote.call.octets());
        octets[SOURCE_NDIGIS] = local.digipeaters.len() as u8;
        octets[DEST_NDIGIS] = remote.digipeaters.len() as u8;
        write_digipeaters(&mut octets[SOURCE_DIGIPEATERS..DEST_DIGIPEATERS], &local.digipeaters);
        write_digipeaters(&mut octets[DEST_DIGIPEATERS..RANDOM_NUMBER], &remote.digipeaters);
        let random_number = random_number.map_or(0, u32::from);
        octets[RANDOM_NUMBER..FAIL_ADDRESS].copy_from_slice(&random_number.to_ne_bytes());
        if let Some(Station { address, ax25 }) = failed_at {
            octets[FAIL_ADDRESS..FAIL_CALL].copy_from_slice(address.as_bytes());
            octets[FAIL_CALL..].copy_from_slice(&ax25_address(*ax25));
        }
        octets
    }
}

pub(crate) fn unbound_name() -> [u8; FULL] {
    let mut name = [0; FULL];
    name[..FAMILY].copy_from_slice(&AF_ROSE.to_ne_bytes());
    name
}

fn count(octets: &[u8]) -> Result<usize, Errno> {
    if octets.len() != SOCKADDR && octets.len() != FULL {
        return Err(Errno::INVAL);
    }
    let mut ndigis = [0; INT];
    ndigis.copy_from_slice(&octets[NDIGIS..DIGIPEATERS]);
    let ndigis = i32::from_ne_bytes(ndigis);
    if octets.len() == SOCKADDR && ndigis > SHORT_DIGIS {
        return Err(Errno::INVAL);
    }
    let ndigis = ndigis.cast_unsigned() as usize;
    if ndigis > MAX_DIGIS {
        return Err(Errno::INVAL);
    }
    Ok(ndigis)
}

fn rose_address_at(octets: &[u8], at: usize) -> Result<Address, Errno> {
    let mut address = [0; ROSE_ADDRESS];
    address.copy_from_slice(&octets[at..at + ROSE_ADDRESS]);
    Address::from_bytes(address).map_err(|_| Errno::INVAL)
}

fn callsign_at(octets: &[u8], at: usize) -> [u8; ADDRESS] {
    let mut callsign = [0; ADDRESS];
    callsign.copy_from_slice(&octets[at..at + ADDRESS]);
    callsign
}

impl Sockopt {
    pub(crate) fn read(number: i32, value: &[u8]) -> Result<Self, Errno> {
        let int = option_int(value)?;
        let option = match SockoptName::read(number)? {
            SockoptName::Defer => Some(Self::Defer(Defer::of(int))),
            SockoptName::T1 => Seconds::new(int).map(|t1| Self::Circuit(CircuitOption::T1(t1))),
            SockoptName::T2 => Seconds::new(int).map(|t2| Self::Circuit(CircuitOption::T2(t2))),
            SockoptName::T3 => Seconds::new(int).map(|t3| Self::Circuit(CircuitOption::T3(t3))),
            SockoptName::Idle => Some(Self::Circuit(CircuitOption::Idle(Minutes(int)))),
            SockoptName::Qbitincl => Some(Self::Qbitincl(Qbitincl::of(int))),
            SockoptName::Holdback => {
                Seconds::new(int).map(|hold| Self::Circuit(CircuitOption::Holdback(hold)))
            }
        };
        option.ok_or(Errno::INVAL)
    }

    pub(crate) fn write(self, length: OptionLength) -> Vec<u8> {
        length.encode_int(self.int().cast_signed())
    }

    pub(crate) fn int(self) -> u32 {
        match self {
            Self::Circuit(
                CircuitOption::T1(seconds)
                | CircuitOption::T2(seconds)
                | CircuitOption::T3(seconds)
                | CircuitOption::Holdback(seconds),
            ) => seconds.0.get(),
            Self::Circuit(CircuitOption::Idle(minutes)) => minutes.0,
            Self::Defer(defer) => defer as u32,
            Self::Qbitincl(qbitincl) => qbitincl as u32,
        }
    }
}

impl Named for Sockopt {
    type Name = SockoptName;

    fn name(self) -> SockoptName {
        match self {
            Self::Defer(_) => SockoptName::Defer,
            Self::Circuit(CircuitOption::T1(_)) => SockoptName::T1,
            Self::Circuit(CircuitOption::T2(_)) => SockoptName::T2,
            Self::Circuit(CircuitOption::T3(_)) => SockoptName::T3,
            Self::Circuit(CircuitOption::Idle(_)) => SockoptName::Idle,
            Self::Qbitincl(_) => SockoptName::Qbitincl,
            Self::Circuit(CircuitOption::Holdback(_)) => SockoptName::Holdback,
        }
    }

    fn default_of(name: SockoptName) -> Self {
        match name {
            SockoptName::Defer => Self::Defer(Defer::Off),
            SockoptName::T1 => Self::Circuit(CircuitOption::T1(DEFAULT_T1)),
            SockoptName::T2 => Self::Circuit(CircuitOption::T2(DEFAULT_T2)),
            SockoptName::T3 => Self::Circuit(CircuitOption::T3(DEFAULT_T3)),
            SockoptName::Idle => Self::Circuit(CircuitOption::Idle(DEFAULT_IDLE)),
            SockoptName::Qbitincl => Self::Qbitincl(Qbitincl::Off),
            SockoptName::Holdback => Self::Circuit(CircuitOption::Holdback(DEFAULT_HOLDBACK)),
        }
    }
}

impl SockoptName {
    pub(crate) fn read(number: i32) -> Result<Self, Errno> {
        match number {
            ROSE_DEFER => Ok(Self::Defer),
            ROSE_T1 => Ok(Self::T1),
            ROSE_T2 => Ok(Self::T2),
            ROSE_T3 => Ok(Self::T3),
            ROSE_IDLE => Ok(Self::Idle),
            ROSE_QBITINCL => Ok(Self::Qbitincl),
            ROSE_HOLDBACK => Ok(Self::Holdback),
            _ => Err(Errno::NOPROTOOPT),
        }
    }
}

impl Defer {
    pub(crate) fn of(int: u32) -> Self {
        if int == 0 { Self::Off } else { Self::On }
    }
}

impl Qbitincl {
    pub(crate) fn of(int: u32) -> Self {
        if int == 0 { Self::Off } else { Self::On }
    }
}

impl From<CircuitOption> for Setting {
    fn from(circuit: CircuitOption) -> Self {
        match circuit {
            CircuitOption::T1(seconds) => Self::T1(seconds.duration().min(TIMER_MOST)),
            CircuitOption::T2(seconds) => Self::T2(seconds.duration().min(TIMER_MOST)),
            CircuitOption::T3(seconds) => Self::T3(seconds.duration().min(TIMER_MOST)),
            CircuitOption::Idle(minutes) => {
                Self::Idle(minutes.duration().map(|idle| idle.min(IDLE_MOST)))
            }
            CircuitOption::Holdback(seconds) => Self::HoldBack(seconds.duration().min(TIMER_MOST)),
        }
    }
}

impl Ioctl {
    pub(crate) fn read(request: u64, argument: &[u8]) -> Result<Self, Errno> {
        match request {
            SIOCRSGCAUSE => Ok(Self::GetCause),
            SIOCRSSCAUSE => {
                let [cause, diagnostic] = argument.try_into().map_err(|_| Errno::INVAL)?;
                Ok(Self::SetCause(Cause { cause, diagnostic }))
            }
            SIOCRSSL2CALL => {
                let callsign = argument.try_into().map_err(|_| Errno::INVAL)?;
                ax25::slot(callsign).map(Self::SetL2Call)
            }
            SIOCRSACCEPT => Ok(Self::Accept),
            SIOCRSGL2CALL => Ok(Self::GetL2Call),
            SIOCRSGFACILITIES => Ok(Self::GetFacilities),
            _ => admin_name(request).map(Self::Admin).ok_or(Errno::INVAL),
        }
    }
}

fn admin_name(request: u64) -> Option<AdminName> {
    match request {
        libc::SIOCADDRT => Some(AdminName::AddRoute),
        libc::SIOCDELRT => Some(AdminName::DeleteRoute),
        SIOCRSCLRRT => Some(AdminName::ClearRoutes),
        _ => None,
    }
}

impl Admin {
    pub(crate) fn read(name: AdminName, argument: &[u8]) -> Result<Self, Errno> {
        match name {
            AdminName::AddRoute => {
                let given: &[u8; ROUTE_STRUCT] = argument.try_into().map_err(|_| Errno::INVAL)?;
                let count = usize::from(given[ROUTE_NDIGIS]);
                let digipeaters = digipeaters(&given[ROUTE_DIGIPEATERS..], count)?;
                Ok(Self::AddRoute { route: route(given)?, digipeaters })
            }
            AdminName::DeleteRoute => {
                let given: &[u8; ROUTE_STRUCT] = argument.try_into().map_err(|_| Errno::INVAL)?;
                route(given).map(Self::DeleteRoute)
            }
            AdminName::ClearRoutes => Ok(Self::ClearRoutes),
        }
    }
}

fn route(given: &[u8; ROUTE_STRUCT]) -> Result<Route, Errno> {
    let digits = u16::from_ne_bytes([given[ROUTE_MASK], given[ROUTE_MASK + 1]]);
    Ok(Route {
        address: rose_address_at(given, ROUTE_ADDRESS)?,
        digits: Bounded::new(u32::from(digits)).ok_or(Errno::INVAL)?,
        neighbor: address_at(given, ROUTE_NEIGHBOR)?,
        device: Device::new(&given[ROUTE_DEVICE..ROUTE_NDIGIS]),
    })
}

pub(crate) fn cause_struct(cause: Cause) -> [u8; 2] {
    [cause.cause, cause.diagnostic]
}

pub(crate) fn l2call(node: Option<station::Id>) -> [u8; ADDRESS] {
    node.map_or([0; ADDRESS], ax25_address)
}

pub(crate) fn connect_failed(why: &packet::NotConnected<Rose>) -> Errno {
    match why {
        packet::NotConnected::Failed(Failure::Protocol(cleared))
            if cleared.neighbor_out_of_order() =>
        {
            Errno::NETUNREACH
        }
        packet::NotConnected::Failed(Failure::Protocol(_)) => Errno::CONNREFUSED,
        packet::NotConnected::Failed(Failure::Local(Local::NoRoute | Local::NoRoom)) => {
            Errno::NETUNREACH
        }
        packet::NotConnected::Failed(Failure::Local(reason)) => errno_of_local(*reason),
        packet::NotConnected::Error(why) => errno_of(why),
    }
}

#[cfg(test)]
mod tests;
