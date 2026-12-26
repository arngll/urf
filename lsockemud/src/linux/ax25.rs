// SPDX-License-Identifier: ISC

use std::mem::offset_of;
use std::num::NonZeroU32;
use std::time::Duration;

use libc::c_long;
use rax25_wire::ioctl;
use rax25_wire::ioctl::ax25::{
    MAX_DIGIS, SIOCAX25ADDUID, SIOCAX25CTLCON, SIOCAX25DELUID, SIOCAX25GETINFO, SIOCAX25GETINFOOLD,
    SIOCAX25GETUID, SIOCAX25NOUID, SIOCAX25OPTRT,
};
use rustix::io::Errno;
use rustix::process::Uid;
use urf::ax25::wire::{
    CallStatus, Ended, IDLE_MOST, NotConnected, Path, Setting, T2_MOST, T3_MOST, Version,
};
use urf::ax25::{N2, T1};
use urf::codec::Input;
use urf::interface;
use urf::monitor::Hop;
use urf::packet;
use urf::packet::calls::{Ax25, Cause, SequenceNumbers};
use urf::packet::wire::Bounded;
use urf::station;
use urf::station::codec::{DecodeError, WireId};

use super::option::{Named, Options};
use super::{
    INT, Minutes, OptionLength, Seconds, ax25_address, errno_of, errno_of_local, minutes_left,
    option_int, retries, seconds_left, u32_at,
};
use crate::associations::{Change, Policy};
use crate::config::User;

pub(crate) const SOL_AX25: i32 = 257;

const AF_AX25: u16 = libc::AF_AX25 as u16;
pub(crate) const ADDRESS: usize = size_of::<ioctl::ax25::Address>();
pub(crate) const CALL: usize = offset_of!(ioctl::ax25::Sockaddr, call);
pub(crate) const NDIGIS: usize = offset_of!(ioctl::ax25::Sockaddr, ndigis);
pub(crate) const SOCKADDR: usize = size_of::<ioctl::ax25::Sockaddr>();
const OLD_FULL: usize = SOCKADDR + 6 * ADDRESS;
pub(crate) const FULL: usize = SOCKADDR + 8 * ADDRESS;
const NULL: [u8; ADDRESS] = [0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x00];
const CHARACTER: u8 = 0xfe;
const SSID: u8 = 0x1e;
const REPEATED: u8 = 0x80;

const AX25_WINDOW: i32 = 1;
const AX25_T1: i32 = 2;
const AX25_N2: i32 = 3;
const AX25_T3: i32 = 4;
const AX25_T2: i32 = 5;
const AX25_BACKOFF: i32 = 6;
const AX25_EXTSEQ: i32 = 7;
const AX25_PIDINCL: i32 = 8;
const AX25_IDLE: i32 = 9;
const AX25_PACLEN: i32 = 10;
const AX25_IAMDIGI: i32 = 12;
const AX25_KILL: i32 = 99;

const DEVICE_NAME: usize = libc::IFNAMSIZ - 1;
const WINDOW_MOD8: u32 = 7;
const WINDOW_MOD128: u32 = 63;
const PACLEN_MIN: u32 = 16;

const INFO_DEPRECATED_WORDS: usize = size_of::<ioctl::ax25::InfoDeprecated>() / INT;
const UNREPORTED: u32 = 0;
const ROUND_TRIPS_PER_T1: u32 = 2;

const NO_UID: u32 = u32::MAX;
const ROUTE_PORT: usize = offset_of!(ioctl::ax25::Routes, port_addr);
const ROUTE_DESTINATION: usize = offset_of!(ioctl::ax25::Routes, dest_addr);
const ROUTE_COUNT: usize = offset_of!(ioctl::ax25::Routes, digi_count);
const ROUTE_DIGIPEATERS: usize = offset_of!(ioctl::ax25::Routes, digi_addr);
const ROUTES_STRUCT: usize = size_of::<ioctl::ax25::Routes>();
const OPTION_PORT: usize = offset_of!(ioctl::ax25::RouteOpt, port_addr);
const OPTION_DESTINATION: usize = offset_of!(ioctl::ax25::RouteOpt, dest_addr);
const OPTION_COMMAND: usize = offset_of!(ioctl::ax25::RouteOpt, cmd);
const OPTION_ARGUMENT: usize = offset_of!(ioctl::ax25::RouteOpt, arg);
const ROUTE_OPTION_STRUCT: usize = size_of::<ioctl::ax25::RouteOpt>();
const AX25_SET_RT_IPMODE: i32 = 2;
const CONTROL_PORT: usize = offset_of!(ioctl::ax25::Ctl, port_addr);
const CONTROL_SOURCE: usize = offset_of!(ioctl::ax25::Ctl, source_addr);
const CONTROL_DESTINATION: usize = offset_of!(ioctl::ax25::Ctl, dest_addr);
const CONTROL_COMMAND: usize = offset_of!(ioctl::ax25::Ctl, cmd);
const CONTROL_ARGUMENT: usize = offset_of!(ioctl::ax25::Ctl, arg);
const CONTROL_COUNT: usize = offset_of!(ioctl::ax25::Ctl, digi_count);
const CONTROL_DIGIPEATERS: usize = offset_of!(ioctl::ax25::Ctl, digi_addr);
const CONTROL_STRUCT: usize = size_of::<ioctl::ax25::Ctl>();

const DEFAULT_WINDOW: Window = Window(Bounded::new(2).unwrap());
const DEFAULT_T1: Seconds = Seconds(NonZeroU32::new(10).unwrap());
const DEFAULT_T2: Seconds = Seconds(NonZeroU32::new(3).unwrap());
const DEFAULT_T3: Seconds = Seconds(NonZeroU32::new(300).unwrap());
const DEFAULT_N2: N2 = N2::new(10).unwrap();
const DEFAULT_IDLE: Minutes = Minutes(0);
const DEFAULT_VERSION: Version = Version::V2_0;
const DEFAULT_PACLEN: Paclen = Paclen(Bounded::new(256).unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    Null,
    Address(station::Id),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sockaddr {
    address: station::Id,
    digipeaters: Vec<Slot>,
    repeated: usize,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SockaddrOctets<'a> {
    octets: &'a [u8],
}

impl Slot {
    pub(crate) fn octets(self) -> [u8; ADDRESS] {
        match self {
            Self::Null => NULL,
            Self::Address(id) => ax25_address(id),
        }
    }
}

impl<'a> SockaddrOctets<'a> {
    pub(crate) fn read(octets: &'a [u8]) -> Result<Self, Errno> {
        let length = octets.len();
        if length != SOCKADDR && !(OLD_FULL..=FULL).contains(&length) {
            return Err(Errno::INVAL);
        }
        if u16::from_ne_bytes([octets[0], octets[1]]) != AF_AX25 {
            return Err(Errno::INVAL);
        }
        Ok(Self { octets })
    }

    pub(crate) fn sockaddr(self) -> Result<Sockaddr, Errno> {
        let address = address(self.call())?;
        let slots = self.slots()?;
        let digipeaters = slots.iter().map(|&octets| slot(octets)).collect::<Result<_, _>>()?;
        let marked = slots.iter().rposition(|octets| octets[ADDRESS - 1] & REPEATED != 0);
        let repeated = marked.map_or(0, |last| last + 1);
        Ok(Sockaddr { address, digipeaters, repeated })
    }

    pub(crate) fn full(self) -> Result<[u8; FULL], Errno> {
        Ok(full_sockaddr(AF_AX25, self.call(), self.slots()?.iter().copied()))
    }

    fn slots(self) -> Result<&'a [[u8; ADDRESS]], Errno> {
        let (slots, _) = self.octets[SOCKADDR..].as_chunks::<ADDRESS>();
        Ok(&slots[..self.count(slots.len())?])
    }

    fn call(self) -> [u8; ADDRESS] {
        let mut call = [0; ADDRESS];
        call.copy_from_slice(&self.octets[CALL..CALL + ADDRESS]);
        call
    }

    fn count(self, slots: usize) -> Result<usize, Errno> {
        if self.octets.len() == SOCKADDR {
            return Ok(0);
        }
        let mut ndigis = [0; INT];
        ndigis.copy_from_slice(&self.octets[NDIGIS..SOCKADDR]);
        let count = usize::try_from(i32::from_ne_bytes(ndigis)).map_err(|_| Errno::INVAL)?;
        if count > slots {
            return Err(Errno::INVAL);
        }
        Ok(count)
    }
}

pub(crate) fn slot(octets: [u8; ADDRESS]) -> Result<Slot, Errno> {
    let (characters, ssid) = octets.split_at(ADDRESS - 1);
    let spaces = characters.iter().zip(&NULL).all(|(&octet, &null)| octet & CHARACTER == null);
    if spaces && ssid[0] & SSID == 0 {
        return Ok(Slot::Null);
    }
    address(octets).map(Slot::Address)
}

pub(crate) fn address(octets: [u8; ADDRESS]) -> Result<station::Id, Errno> {
    let mut input = Input::new(&octets[..]);
    match WireId::parser::<DecodeError>(&mut input) {
        Ok((wire, _)) => Ok(wire.id),
        Err(_) => Err(Errno::INVAL),
    }
}

impl Sockaddr {
    pub(crate) fn name(address: station::Id, port: Slot) -> Self {
        Self { address, digipeaters: vec![port], repeated: 0 }
    }

    pub(crate) fn peer(address: station::Id, via: &Path, repeated: usize) -> Self {
        let digipeaters = via.iter().copied().map(Slot::Address).collect();
        Self { address, digipeaters, repeated }
    }

    pub(crate) fn address(&self) -> station::Id {
        self.address
    }

    pub(crate) fn digipeaters(&self) -> &[Slot] {
        &self.digipeaters
    }

    pub(crate) fn repeated(&self) -> usize {
        self.repeated
    }

    pub(crate) fn path(&self) -> Result<Path, Errno> {
        let addresses = self.digipeaters.iter().map(|slot| match slot {
            Slot::Address(id) => Ok(*id),
            Slot::Null => Err(Errno::INVAL),
        });
        Path::new(addresses.collect::<Result<_, _>>()?).map_err(|_| Errno::INVAL)
    }

    pub(crate) fn read(octets: &[u8]) -> Result<Self, Errno> {
        SockaddrOctets::read(octets)?.sockaddr()
    }

    pub(crate) fn write(&self) -> [u8; FULL] {
        let digipeaters = self.digipeaters.iter().enumerate().map(|(at, slot)| {
            let mut octets = slot.octets();
            if at < self.repeated {
                octets[ADDRESS - 1] |= REPEATED;
            }
            octets
        });
        full_sockaddr(AF_AX25, ax25_address(self.address), digipeaters)
    }
}

pub(crate) fn unbound_name(port: Slot) -> [u8; FULL] {
    full_sockaddr(AF_AX25, [0; ADDRESS], [port.octets()].into_iter())
}

pub(crate) fn datagram_source(source: station::Id, command: bool, via: &[Hop]) -> [u8; FULL] {
    let source = WireId::new(source, !command).encode(via.is_empty());
    let digipeaters = via
        .iter()
        .enumerate()
        .map(|(at, hop)| WireId::new(hop.id, hop.repeated).encode(at + 1 == via.len()));
    full_sockaddr(AF_AX25, source, digipeaters)
}

pub(crate) fn full_sockaddr(
    family: u16,
    call: [u8; ADDRESS],
    digipeaters: impl ExactSizeIterator<Item = [u8; ADDRESS]>,
) -> [u8; FULL] {
    let mut octets = [0; FULL];
    octets[..CALL].copy_from_slice(&family.to_ne_bytes());
    octets[CALL..CALL + ADDRESS].copy_from_slice(&call);
    octets[NDIGIS..SOCKADDR].copy_from_slice(&(digipeaters.len() as i32).to_ne_bytes());
    let (slots, _) = octets[SOCKADDR..].as_chunks_mut::<ADDRESS>();
    for (written, digipeater) in slots.iter_mut().zip(digipeaters) {
        *written = digipeater;
    }
    octets
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SockoptName {
    Circuit(CircuitOptionName),
    Socket(SocketOptionName),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CircuitOptionName {
    Window,
    T1,
    T2,
    T3,
    N2,
    Idle,
    Extseq,
    Paclen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SocketOptionName {
    Backoff,
    Pidincl,
    Iamdigi,
    BindToDevice,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Sockopt {
    Circuit(CircuitOption),
    Socket(SocketOption),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CircuitOption {
    Window(Window),
    T1(Seconds),
    T2(Seconds),
    T3(Seconds),
    N2(N2),
    Idle(Minutes),
    Extseq(Version),
    Paclen(Paclen),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SocketOption {
    Backoff(Backoff),
    Pidincl(Pidincl),
    Iamdigi(Iamdigi),
    BindToDevice(Device),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window(Bounded<1, 127>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Paclen(Bounded<1, 65_535>);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Backoff {
    None = 0,
    #[default]
    Linear = 1,
    Exponential = 2,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Pidincl {
    #[default]
    Off = 0,
    On = 1,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Iamdigi {
    #[default]
    Off = 0,
    On = 1,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Device(Vec<u8>);

pub(crate) type CircuitOptions = Options<CircuitOption>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InfoForm {
    Present,
    Deprecated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ioctl {
    Info(InfoForm),
    Uid(station::Id),
    Admin(AdminName),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AdminName {
    AddRoute,
    DeleteRoute,
    RouteOption,
    AddUid,
    DeleteUid,
    NoUid,
    Control,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Admin {
    AddRoute(Route),
    DeleteRoute { port: station::Id, destination: station::Id },
    RouteOption { port: station::Id, destination: station::Id, mode: IpMode },
    Associations(Change),
    Control(Control),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Control {
    pub(crate) port: station::Id,
    pub(crate) source: station::Id,
    pub(crate) destination: station::Id,
    pub(crate) digipeaters: Path,
    pub(crate) action: Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Kill,
    Set { name: CircuitOptionName, value: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) port: station::Id,
    pub(crate) destination: station::Id,
    pub(crate) digipeaters: Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IpMode {
    Default,
    Datagram,
    VirtualCircuit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DataLink {
    Disconnected = 0,
    AwaitingConnection = 1,
    AwaitingRelease = 2,
    Connected = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Info {
    pub(crate) n2: u32,
    pub(crate) t1: u32,
    pub(crate) t2: u32,
    pub(crate) t3: u32,
    pub(crate) idle: u32,
    pub(crate) data_link: DataLink,
    pub(crate) snd_q: u32,
    pub(crate) sequence: SequenceNumbers,
    pub(crate) paclen: u32,
    pub(crate) window: u32,
    pub(crate) running: Running,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Running {
    pub(crate) retries: u32,
    pub(crate) t1: u32,
    pub(crate) t2: u32,
    pub(crate) t3: u32,
    pub(crate) idle: u32,
}

impl From<CallStatus> for Running {
    fn from(status: CallStatus) -> Self {
        Self {
            retries: retries(status.tries),
            t1: seconds_left(status.t1_left),
            t2: seconds_left(status.t2_left),
            t3: seconds_left(status.t3_left),
            idle: minutes_left(status.idle_left),
        }
    }
}

impl SockoptName {
    pub(crate) fn read(number: i32) -> Result<Self, Errno> {
        let circuit = CircuitOptionName::read(number).map(Self::Circuit);
        let socket = || SocketOptionName::read(number).map(Self::Socket);
        circuit.or_else(socket).ok_or(Errno::NOPROTOOPT)
    }
}

impl CircuitOptionName {
    fn read(number: i32) -> Option<Self> {
        match number {
            AX25_WINDOW => Some(Self::Window),
            AX25_T1 => Some(Self::T1),
            AX25_N2 => Some(Self::N2),
            AX25_T3 => Some(Self::T3),
            AX25_T2 => Some(Self::T2),
            AX25_EXTSEQ => Some(Self::Extseq),
            AX25_IDLE => Some(Self::Idle),
            AX25_PACLEN => Some(Self::Paclen),
            _ => None,
        }
    }
}

impl SocketOptionName {
    fn read(number: i32) -> Option<Self> {
        match number {
            AX25_BACKOFF => Some(Self::Backoff),
            AX25_PIDINCL => Some(Self::Pidincl),
            AX25_IAMDIGI => Some(Self::Iamdigi),
            libc::SO_BINDTODEVICE => Some(Self::BindToDevice),
            _ => None,
        }
    }
}

impl Sockopt {
    pub(crate) fn read(number: i32, value: &[u8], version: Version) -> Result<Self, Errno> {
        let int = option_int(value)?;
        match SockoptName::read(number)? {
            SockoptName::Circuit(name) => CircuitOption::new(name, int, version).map(Self::Circuit),
            SockoptName::Socket(name) => SocketOption::new(name, int, value).map(Self::Socket),
        }
    }

    pub(crate) fn write(&self, length: OptionLength) -> Vec<u8> {
        match self {
            Self::Circuit(circuit) => length.encode_int(circuit.int().cast_signed()),
            Self::Socket(SocketOption::Backoff(backoff)) => length.encode_int(*backoff as i32),
            Self::Socket(SocketOption::Pidincl(pidincl)) => length.encode_int(*pidincl as i32),
            Self::Socket(SocketOption::Iamdigi(iamdigi)) => length.encode_int(*iamdigi as i32),
            Self::Socket(SocketOption::BindToDevice(device)) => [&device.0[..], &[0]].concat(),
        }
    }
}

impl CircuitOption {
    pub(crate) fn new(name: CircuitOptionName, int: u32, version: Version) -> Result<Self, Errno> {
        let circuit = match name {
            CircuitOptionName::Window => Window::new(int, version).map(Self::Window),
            CircuitOptionName::T1 => Seconds::new(int).map(Self::T1),
            CircuitOptionName::T2 => Seconds::new(int).map(Self::T2),
            CircuitOptionName::T3 => Seconds::new(int).map(Self::T3),
            CircuitOptionName::N2 => u8::try_from(int).ok().and_then(N2::new).map(Self::N2),
            CircuitOptionName::Idle => Some(Self::Idle(Minutes(int))),
            CircuitOptionName::Extseq => Some(Self::Extseq(extseq(int))),
            CircuitOptionName::Paclen => Paclen::new(int).map(Self::Paclen),
        };
        circuit.ok_or(Errno::INVAL)
    }

    pub(crate) fn setting(self) -> Setting {
        match self {
            Self::Window(window) => Setting::Window(window.0),
            Self::T1(seconds) => Setting::T1(T1::nearest(seconds.duration())),
            Self::T2(seconds) => Setting::T2(seconds.duration().min(T2_MOST)),
            Self::T3(seconds) => Setting::T3(Some(seconds.duration().min(T3_MOST))),
            Self::N2(n2) => Setting::N2(n2),
            Self::Idle(minutes) => {
                Setting::Idle(minutes.duration().map(|idle| idle.min(IDLE_MOST)))
            }
            Self::Extseq(version) => Setting::Version(version),
            Self::Paclen(paclen) => Setting::Paclen(paclen.0),
        }
    }

    fn int(self) -> u32 {
        match self {
            Self::Window(window) => window.0.get(),
            Self::T1(seconds) | Self::T2(seconds) | Self::T3(seconds) => seconds.0.get(),
            Self::N2(n2) => n2.get().get().into(),
            Self::Idle(minutes) => minutes.0,
            Self::Extseq(Version::V2_0) => 0,
            Self::Extseq(Version::V2_2) => 1,
            Self::Paclen(paclen) => paclen.0.get(),
        }
    }
}

impl Named for CircuitOption {
    type Name = CircuitOptionName;

    fn name(self) -> CircuitOptionName {
        match self {
            Self::Window(_) => CircuitOptionName::Window,
            Self::T1(_) => CircuitOptionName::T1,
            Self::T2(_) => CircuitOptionName::T2,
            Self::T3(_) => CircuitOptionName::T3,
            Self::N2(_) => CircuitOptionName::N2,
            Self::Idle(_) => CircuitOptionName::Idle,
            Self::Extseq(_) => CircuitOptionName::Extseq,
            Self::Paclen(_) => CircuitOptionName::Paclen,
        }
    }

    fn default_of(name: CircuitOptionName) -> Self {
        match name {
            CircuitOptionName::Window => Self::Window(DEFAULT_WINDOW),
            CircuitOptionName::T1 => Self::T1(DEFAULT_T1),
            CircuitOptionName::T2 => Self::T2(DEFAULT_T2),
            CircuitOptionName::T3 => Self::T3(DEFAULT_T3),
            CircuitOptionName::N2 => Self::N2(DEFAULT_N2),
            CircuitOptionName::Idle => Self::Idle(DEFAULT_IDLE),
            CircuitOptionName::Extseq => Self::Extseq(DEFAULT_VERSION),
            CircuitOptionName::Paclen => Self::Paclen(DEFAULT_PACLEN),
        }
    }
}

fn extseq(int: u32) -> Version {
    match int {
        0 => Version::V2_0,
        _ => Version::V2_2,
    }
}

impl SocketOption {
    fn new(name: SocketOptionName, int: u32, value: &[u8]) -> Result<Self, Errno> {
        match name {
            SocketOptionName::Backoff => Backoff::new(int).map(Self::Backoff),
            SocketOptionName::Pidincl => Ok(Self::Pidincl(Pidincl::new(int))),
            SocketOptionName::Iamdigi => Ok(Self::Iamdigi(Iamdigi::new(int))),
            SocketOptionName::BindToDevice => Ok(Self::BindToDevice(Device::new(value))),
        }
    }
}

impl Window {
    fn new(int: u32, version: Version) -> Option<Self> {
        let max = match version {
            Version::V2_0 => WINDOW_MOD8,
            Version::V2_2 => WINDOW_MOD128,
        };
        if int > max {
            return None;
        }
        Bounded::new(int).map(Self)
    }
}

impl Paclen {
    fn new(int: u32) -> Option<Self> {
        if int < PACLEN_MIN {
            return None;
        }
        Bounded::new(int).map(Self)
    }
}

impl Backoff {
    fn new(int: u32) -> Result<Self, Errno> {
        match int {
            0 => Ok(Self::None),
            1 => Ok(Self::Linear),
            2 => Ok(Self::Exponential),
            _ => Err(Errno::INVAL),
        }
    }
}

impl Pidincl {
    fn new(int: u32) -> Self {
        match int {
            0 => Self::Off,
            _ => Self::On,
        }
    }
}

impl Iamdigi {
    fn new(int: u32) -> Self {
        match int {
            0 => Self::Off,
            _ => Self::On,
        }
    }
}

impl Device {
    pub(super) fn new(value: &[u8]) -> Self {
        let name = &value[..value.len().min(DEVICE_NAME)];
        let end = name.iter().position(|&octet| octet == 0).unwrap_or(name.len());
        Self(name[..end].to_vec())
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl From<&interface::Name> for Device {
    fn from(name: &interface::Name) -> Self {
        Self(name.as_str().as_bytes().to_vec())
    }
}

impl CircuitOptions {
    pub(crate) fn version(&self) -> Version {
        extseq(self.get(CircuitOptionName::Extseq).int())
    }
}

impl Ioctl {
    pub(crate) fn read(request: u64, argument: &[u8]) -> Result<Self, Errno> {
        match request {
            SIOCAX25GETUID => {
                let sockaddr = associated_sockaddr(argument)?;
                address_at(sockaddr, CALL).map(Self::Uid)
            }
            libc::SIOCADDRT => Ok(Self::Admin(AdminName::AddRoute)),
            libc::SIOCDELRT => Ok(Self::Admin(AdminName::DeleteRoute)),
            SIOCAX25OPTRT => Ok(Self::Admin(AdminName::RouteOption)),
            SIOCAX25ADDUID => Ok(Self::Admin(AdminName::AddUid)),
            SIOCAX25DELUID => Ok(Self::Admin(AdminName::DeleteUid)),
            SIOCAX25NOUID => Ok(Self::Admin(AdminName::NoUid)),
            SIOCAX25CTLCON => Ok(Self::Admin(AdminName::Control)),
            _ => InfoForm::read(request).map(Self::Info),
        }
    }
}

impl Admin {
    pub(crate) fn read(name: AdminName, argument: &[u8]) -> Result<Self, Errno> {
        match name {
            AdminName::AddRoute => route(argument).map(Self::AddRoute),
            AdminName::DeleteRoute => deleted_route(argument),
            AdminName::RouteOption => route_option(argument),
            AdminName::AddUid => added_user(argument).map(Change::Add).map(Self::Associations),
            AdminName::DeleteUid => {
                let sockaddr = associated_sockaddr(argument)?;
                Ok(Self::Associations(Change::Remove(address_at(sockaddr, CALL)?)))
            }
            AdminName::NoUid => policy(argument).map(Change::Policy).map(Self::Associations),
            AdminName::Control => control(argument).map(Self::Control),
        }
    }
}

fn associated_sockaddr(argument: &[u8]) -> Result<&[u8; SOCKADDR], Errno> {
    argument.first_chunk().ok_or(Errno::INVAL)
}

fn added_user(argument: &[u8]) -> Result<User, Errno> {
    let sockaddr = associated_sockaddr(argument)?;
    let uid = u32_at(sockaddr, NDIGIS);
    if uid == NO_UID {
        return Err(Errno::INVAL);
    }
    Ok(User { uid: Uid::from_raw(uid), id: address_at(sockaddr, CALL)? })
}

fn policy(argument: &[u8]) -> Result<Policy, Errno> {
    let value = argument.try_into().map_err(|_| Errno::INVAL)?;
    match c_long::from_ne_bytes(value) {
        0 => Ok(Policy::Allow),
        1 => Ok(Policy::Block),
        _ => Err(Errno::INVAL),
    }
}

fn route(argument: &[u8]) -> Result<Route, Errno> {
    let routes: &[u8; ROUTES_STRUCT] = argument.try_into().map_err(|_| Errno::INVAL)?;
    Ok(Route {
        port: address_at(routes, ROUTE_PORT)?,
        destination: address_at(routes, ROUTE_DESTINATION)?,
        digipeaters: digipeaters(&routes[ROUTE_DIGIPEATERS..], routes[ROUTE_COUNT].into())?,
    })
}

fn deleted_route(argument: &[u8]) -> Result<Admin, Errno> {
    let routes: &[u8; ROUTES_STRUCT] = argument.try_into().map_err(|_| Errno::INVAL)?;
    let port = address_at(routes, ROUTE_PORT)?;
    Ok(Admin::DeleteRoute { port, destination: address_at(routes, ROUTE_DESTINATION)? })
}

fn route_option(argument: &[u8]) -> Result<Admin, Errno> {
    let option: &[u8; ROUTE_OPTION_STRUCT] = argument.try_into().map_err(|_| Errno::INVAL)?;
    if u32_at(option, OPTION_COMMAND).cast_signed() != AX25_SET_RT_IPMODE {
        return Err(Errno::INVAL);
    }
    let mode = ip_mode(u32_at(option, OPTION_ARGUMENT).cast_signed())?;
    let port = address_at(option, OPTION_PORT)?;
    Ok(Admin::RouteOption { port, destination: address_at(option, OPTION_DESTINATION)?, mode })
}

fn control(argument: &[u8]) -> Result<Control, Errno> {
    let control: &[u8; CONTROL_STRUCT] = argument.try_into().map_err(|_| Errno::INVAL)?;
    let count = control[CONTROL_COUNT].into();
    let mut value = [0; size_of::<u64>()];
    value.copy_from_slice(&control[CONTROL_ARGUMENT..CONTROL_COUNT]);
    let action = action(u32_at(control, CONTROL_COMMAND), u64::from_ne_bytes(value))?;
    Ok(Control {
        port: address_at(control, CONTROL_PORT)?,
        source: address_at(control, CONTROL_SOURCE)?,
        destination: address_at(control, CONTROL_DESTINATION)?,
        digipeaters: digipeaters(&control[CONTROL_DIGIPEATERS..], count)?,
        action,
    })
}

fn action(command: u32, argument: u64) -> Result<Action, Errno> {
    let name = match command.cast_signed() {
        AX25_KILL => return Ok(Action::Kill),
        AX25_WINDOW => CircuitOptionName::Window,
        AX25_T1 => CircuitOptionName::T1,
        AX25_N2 => CircuitOptionName::N2,
        AX25_T3 => CircuitOptionName::T3,
        AX25_T2 => CircuitOptionName::T2,
        AX25_IDLE => CircuitOptionName::Idle,
        AX25_PACLEN => CircuitOptionName::Paclen,
        _ => return Err(Errno::INVAL),
    };
    let value = u32::try_from(argument).map_err(|_| Errno::INVAL)?;
    Ok(Action::Set { name, value })
}

fn ip_mode(argument: i32) -> Result<IpMode, Errno> {
    match u8::try_from(argument) {
        Ok(b' ') => Ok(IpMode::Default),
        Ok(b'D') => Ok(IpMode::Datagram),
        Ok(b'V') => Ok(IpMode::VirtualCircuit),
        _ => Err(Errno::INVAL),
    }
}

pub(crate) fn address_at(octets: &[u8], at: usize) -> Result<station::Id, Errno> {
    let octets = octets.get(at..at + ADDRESS).ok_or(Errno::INVAL)?;
    address(octets.try_into().map_err(|_| Errno::INVAL)?)
}

pub(crate) fn digipeaters(slots: &[u8], count: usize) -> Result<Path, Errno> {
    if count > MAX_DIGIS {
        return Err(Errno::INVAL);
    }
    let hops = (0..count).map(|hop| address_at(slots, hop * ADDRESS));
    Path::new(hops.collect::<Result<_, _>>()?).map_err(|_| Errno::INVAL)
}

impl InfoForm {
    fn read(request: u64) -> Result<Self, Errno> {
        match request {
            SIOCAX25GETINFO => Ok(Self::Present),
            SIOCAX25GETINFOOLD => Ok(Self::Deprecated),
            _ => Err(Errno::INVAL),
        }
    }
}

impl Info {
    pub(crate) fn new(options: &CircuitOptions, data_link: DataLink) -> Self {
        Self {
            n2: options.get(CircuitOptionName::N2).int(),
            t1: options.get(CircuitOptionName::T1).int(),
            t2: options.get(CircuitOptionName::T2).int(),
            t3: options.get(CircuitOptionName::T3).int(),
            idle: options.get(CircuitOptionName::Idle).int(),
            data_link,
            snd_q: 0,
            sequence: SequenceNumbers::default(),
            paclen: options.get(CircuitOptionName::Paclen).int(),
            window: options.get(CircuitOptionName::Window).int(),
            running: Running::default(),
        }
    }

    pub(crate) fn round_trip(&self, measured: Option<Duration>) -> u32 {
        match measured {
            Some(measured) => u32::try_from(measured.as_secs()).unwrap_or(u32::MAX),
            None => self.t1 / ROUND_TRIPS_PER_T1,
        }
    }

    pub(crate) fn write(&self, form: InfoForm) -> Vec<u8> {
        let SequenceNumbers { send, receive, acknowledged } = self.sequence;
        let Running { retries, t1, t2, t3, idle } = self.running;
        let words = [
            self.n2,
            retries,
            self.t1,
            t1,
            self.t2,
            t2,
            self.t3,
            t3,
            self.idle,
            idle,
            self.data_link as u32,
            UNREPORTED,
            self.snd_q,
            send.into(),
            receive.into(),
            acknowledged.into(),
            send.into(),
            self.paclen,
            self.window,
        ];
        let words = match form {
            InfoForm::Present => &words[..],
            InfoForm::Deprecated => &words[..INFO_DEPRECATED_WORDS],
        };
        words.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }
}

pub(crate) fn not_connected(reason: NotConnected) -> Errno {
    match reason {
        NotConnected::Refused | NotConnected::FrameReject | NotConnected::Unknown => {
            Errno::CONNREFUSED
        }
        NotConnected::TimedOut => Errno::TIMEDOUT,
    }
}

pub(crate) fn ended(reason: Ended) -> Option<Errno> {
    match reason {
        Ended::Disconnected | Ended::Shutdown => None,
        Ended::DmAllAcknowledged | Ended::Reset | Ended::FrameReject | Ended::Unknown => {
            Some(Errno::CONNRESET)
        }
        Ended::TimedOut | Ended::ShutdownUnacknowledged => Some(Errno::TIMEDOUT),
    }
}

pub(crate) fn connect_failed(why: &packet::NotConnected<Ax25>) -> Errno {
    match why {
        packet::NotConnected::Failed(Cause::Protocol(reason)) => not_connected(*reason),
        packet::NotConnected::Failed(Cause::Local(reason)) => errno_of_local(*reason),
        packet::NotConnected::Error(why) => errno_of(why),
    }
}

#[cfg(test)]
mod tests;
