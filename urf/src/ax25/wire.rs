// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::num::NonZeroU16;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use urf_protocol::ax25::{Modulus, Pid};
use urf_protocol::framing;
use urf_protocol::seq::SequenceNumbers;

use crate::ax25::codec::xid::{HdlcOptions, Named};
use crate::ax25::{N2, T1};
use crate::monitor::{Frame, Hop};
use crate::packet::link::{Attempt, Link, Mode, Reception};
use crate::packet::wire::{
    Bounded, Conflict, Malformed, Settings, Via, duration, each, length, moment, octet, optional,
    port_name, port_names, reasons, required, required_pair, span, time_left, wires,
};
use crate::port;
use crate::station;

#[cfg(any(test, feature = "test-util"))]
pub mod testing;

const DIGIPEATERS: usize = 8;

pub type Path = Via<DIGIPEATERS>;

impl Path {
    pub fn info_left(&self, info: usize) -> usize {
        info.saturating_sub(self.len() * framing::ADDRESS)
    }
}

pub const T2_MOST: Duration = Duration::from_secs(300);
pub const T3_MOST: Duration = Duration::from_secs(86_400);
pub const IDLE_MOST: Duration = Duration::from_secs(86_400);
const WINDOW_MOD8: u32 = 7;

impl TryFrom<v1::ax25::Address> for station::Id {
    type Error = Malformed;

    fn try_from(address: v1::ax25::Address) -> Result<Self, Malformed> {
        Ok(Self::new(callsign(&address.callsign)?, ssid(address.ssid)?))
    }
}

impl From<station::Id> for v1::ax25::Address {
    fn from(id: station::Id) -> Self {
        Self { callsign: id.callsign().to_string(), ssid: u32::from(u8::from(id.ssid())) }
    }
}

fn callsign(text: &str) -> Result<station::Callsign, Malformed> {
    text.parse::<station::Callsign>().map_err(|why| Malformed::new("callsign", why))
}

pub(crate) fn ssid_number(ssid: station::Ssid) -> u32 {
    u8::from(ssid).into()
}

pub(crate) fn ssid(n: u32) -> Result<station::Ssid, Malformed> {
    u8::try_from(n)
        .ok()
        .and_then(station::Ssid::from_repr)
        .ok_or_else(|| Malformed::new("ssid", format!("{n} is not 0 to 15")))
}

impl TryFrom<v1::ax25::Pattern> for station::Pattern {
    type Error = Malformed;

    fn try_from(pattern: v1::ax25::Pattern) -> Result<Self, Malformed> {
        Ok(Self {
            callsign: callsign(&pattern.callsign)?,
            ssid: pattern.ssid.map(ssid).transpose()?,
        })
    }
}

impl From<station::Pattern> for v1::ax25::Pattern {
    fn from(pattern: station::Pattern) -> Self {
        Self { callsign: pattern.callsign.to_string(), ssid: pattern.ssid.map(ssid_number) }
    }
}

impl TryFrom<v1::ax25::Digipeater> for Hop {
    type Error = Malformed;

    fn try_from(hop: v1::ax25::Digipeater) -> Result<Self, Malformed> {
        Ok(Self { id: required(hop.address, "address")?, repeated: hop.repeated })
    }
}

impl From<Hop> for v1::ax25::Digipeater {
    fn from(hop: Hop) -> Self {
        Self { address: Some(hop.id.into()), repeated: hop.repeated }
    }
}

pub use v1::ax25::OptionName;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientPid(u8);

impl ClientPid {
    pub const TEXT: Self = Self(0xF0);
    pub const IP: Self = Self(0xCC);
    pub const ARP: Self = Self(0xCD);

    fn parse(field: &str, pid: u32) -> Result<Self, Malformed> {
        let byte = octet(field, pid)?;
        match Pid::from(byte).owner() {
            Some(owner) => {
                Err(Malformed::new(field, format!("{byte:#04X} is the provider's ({owner})")))
            }
            None => Ok(Self(byte)),
        }
    }
}

impl TryFrom<u8> for ClientPid {
    type Error = Malformed;

    fn try_from(pid: u8) -> Result<Self, Malformed> {
        Self::parse("pid", u32::from(pid))
    }
}

impl From<ClientPid> for u8 {
    fn from(pid: ClientPid) -> Self {
        pid.0
    }
}

impl From<ClientPid> for Pid {
    fn from(pid: ClientPid) -> Self {
        Self::from(pid.0)
    }
}

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    strum::Display,
    strum::EnumString,
    strum::EnumIter,
)]
#[strum(serialize_all = "snake_case")]
pub enum Workaround {
    LongInfoFields,
    SegmentUnnegotiated,
}

impl Workaround {
    pub(crate) fn known(n: i32) -> Option<Self> {
        match v1::ax25::Workaround::try_from(n).ok()? {
            v1::ax25::Workaround::Unspecified => None,
            v1::ax25::Workaround::LongInfoFields => Some(Self::LongInfoFields),
            v1::ax25::Workaround::SegmentUnnegotiated => Some(Self::SegmentUnnegotiated),
        }
    }
}

impl From<Workaround> for i32 {
    fn from(option: Workaround) -> Self {
        let wire = match option {
            Workaround::LongInfoFields => v1::ax25::Workaround::LongInfoFields,
            Workaround::SegmentUnnegotiated => v1::ax25::Workaround::SegmentUnnegotiated,
        };
        wire.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::EnumIter)]
pub enum Opening {
    #[strum(serialize = "v20")]
    V20,
    #[strum(serialize = "v20+")]
    V20Plus,
    #[strum(serialize = "v22-")]
    V22Minus,
    #[strum(serialize = "v22")]
    V22,
}

impl Opening {
    pub(crate) fn known(n: i32) -> Option<Self> {
        match v1::ax25::Opening::try_from(n).ok()? {
            v1::ax25::Opening::Unspecified => None,
            v1::ax25::Opening::V20 => Some(Self::V20),
            v1::ax25::Opening::V20Plus => Some(Self::V20Plus),
            v1::ax25::Opening::V22Minus => Some(Self::V22Minus),
            v1::ax25::Opening::V22 => Some(Self::V22),
        }
    }
}

impl From<Opening> for i32 {
    fn from(opening: Opening) -> Self {
        let wire = match opening {
            Opening::V20 => v1::ax25::Opening::V20,
            Opening::V20Plus => v1::ax25::Opening::V20Plus,
            Opening::V22Minus => v1::ax25::Opening::V22Minus,
            Opening::V22 => v1::ax25::Opening::V22,
        };
        wire.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
pub enum Version {
    #[strum(serialize = "2.0")]
    V2_0,
    #[strum(serialize = "2.2")]
    V2_2,
}

impl Version {
    fn parse(field: &str, version: i32) -> Result<Self, Malformed> {
        match v1::ax25::Version::try_from(version) {
            Ok(v1::ax25::Version::Version20) => Ok(Self::V2_0),
            Ok(v1::ax25::Version::Version22) => Ok(Self::V2_2),
            Ok(v1::ax25::Version::Unspecified) => Err(Malformed::absent(field)),
            Err(why) => Err(Malformed::new(field, why)),
        }
    }

    fn known(version: i32) -> Option<Self> {
        Self::parse("version", version).ok()
    }
}

impl From<Version> for i32 {
    fn from(version: Version) -> Self {
        match version {
            Version::V2_0 => v1::ax25::Version::Version20.into(),
            Version::V2_2 => v1::ax25::Version::Version22.into(),
        }
    }
}

pub(crate) fn modulus(field: &str, modulus: i32) -> Result<Modulus, Malformed> {
    match v1::ax25::Modulus::try_from(modulus) {
        Ok(v1::ax25::Modulus::Modulus8) => Ok(Modulus::Mod8),
        Ok(v1::ax25::Modulus::Modulus128) => Ok(Modulus::Mod128),
        Ok(v1::ax25::Modulus::Unspecified) => Err(Malformed::absent(field)),
        Err(why) => Err(Malformed::new(field, why)),
    }
}

pub(crate) fn wire_modulus(modulus: Modulus) -> i32 {
    match modulus {
        Modulus::Mod8 => v1::ax25::Modulus::Modulus8.into(),
        Modulus::Mod128 => v1::ax25::Modulus::Modulus128.into(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    Paclen(Bounded<1, 65_535>),
    Version(Version),
    Window(Bounded<1, 127>),
    N1(Bounded<1, 2048>),
    N2(N2),
    T1(T1),
    T2(Duration),
    T3(Option<Duration>),
    Idle(Option<Duration>),
    Pid(ClientPid),
    Compression(bool),
    EveryPid(bool),
    Stream(bool),
}

impl crate::packet::wire::Setting for Setting {
    type Name = OptionName;

    const STREAM: Self = Self::Stream(true);

    fn paclen(octets: NonZeroU16) -> Result<Self, Malformed> {
        Bounded::parse("paclen", octets.get().into()).map(Self::Paclen)
    }

    fn name(&self) -> Self::Name {
        use OptionName as N;
        match self {
            Self::Paclen(_) => N::Paclen,
            Self::Version(_) => N::Version,
            Self::Window(_) => N::Window,
            Self::N1(_) => N::N1,
            Self::N2(_) => N::N2,
            Self::T1(_) => N::T1,
            Self::T2(_) => N::T2,
            Self::T3(_) => N::T3,
            Self::Idle(_) => N::Idle,
            Self::Pid(_) => N::Pid,
            Self::Compression(_) => N::Compression,
            Self::EveryPid(_) => N::EveryPid,
            Self::Stream(_) => N::Stream,
        }
    }

    fn conflict(settings: &[Self]) -> Option<Conflict> {
        let mod8_only = settings.contains(&Self::Version(Version::V2_0));
        if mod8_only
            && settings.iter().any(|s| matches!(s, Self::Window(k) if k.get() > WINDOW_MOD8))
        {
            return Some(Conflict(format!("a window above {WINDOW_MOD8} with version 2.0")));
        }
        let names_a_pid = settings.iter().any(|s| matches!(s, Self::Pid(_)));
        if names_a_pid && settings.iter().any(|s| matches!(s, Self::EveryPid(_))) {
            return Some(Conflict("one PID and every PID".to_owned()));
        }
        if settings.contains(&Self::Stream(true)) && settings.contains(&Self::EveryPid(true)) {
            return Some(Conflict("a stream and every PID".to_owned()));
        }
        let t1 =
            settings.iter().find_map(|s| if let Self::T1(t) = s { Some(t.get()) } else { None });
        let t2 = settings.iter().find_map(|s| if let Self::T2(t) = s { Some(*t) } else { None });
        t1.zip(t2)
            .is_some_and(|(t1, t2)| t2 > t1)
            .then(|| Conflict("T2 is longer than T1".to_owned()))
    }
}

impl T1 {
    fn parse(field: &str, wire: prost_types::Duration) -> Result<Self, Malformed> {
        let length = length(field, Some(wire))?;
        Self::new(length).ok_or_else(|| {
            let (least, most) = (Self::LEAST, Self::MOST);
            Malformed::new(field, format!("{length:?} is not {least:?} to {most:?}"))
        })
    }
}

impl N2 {
    fn parse(field: &str, n: u32) -> Result<Self, Malformed> {
        u8::try_from(n)
            .ok()
            .and_then(Self::new)
            .ok_or_else(|| Malformed::new(field, format!("{n} is not 1 to {}", Self::MOST)))
    }
}

pub(crate) fn off_when_zero(
    field: &str,
    wire: prost_types::Duration,
    most: Duration,
) -> Result<Option<Duration>, Malformed> {
    let length = duration(field, wire, Duration::ZERO..=most)?;
    Ok((!length.is_zero()).then_some(length))
}

impl TryFrom<v1::ax25::Option> for Setting {
    type Error = Malformed;

    fn try_from(option: v1::ax25::Option) -> Result<Self, Malformed> {
        use v1::ax25::option::Value as V;
        Ok(match option.value.ok_or_else(|| Malformed::absent("value"))? {
            V::Paclen(n) => Self::Paclen(Bounded::parse("paclen", n)?),
            V::Version(version) => Self::Version(Version::parse("version", version)?),
            V::Window(n) => Self::Window(Bounded::parse("window", n)?),
            V::N1(n) => Self::N1(Bounded::parse("n1", n)?),
            V::N2(n) => Self::N2(N2::parse("n2", n)?),
            V::T1(t) => Self::T1(T1::parse("t1", t)?),
            V::T2(t) => Self::T2(duration("t2", t, Duration::ZERO..=T2_MOST)?),
            V::T3(t) => Self::T3(off_when_zero("t3", t, T3_MOST)?),
            V::Idle(t) => Self::Idle(off_when_zero("idle", t, IDLE_MOST)?),
            V::Pid(pid) => Self::Pid(ClientPid::parse("pid", pid)?),
            V::Compression(on) => Self::Compression(on),
            V::EveryPid(on) => Self::EveryPid(on),
            V::Stream(on) => Self::Stream(on),
        })
    }
}

impl From<Setting> for v1::ax25::Option {
    fn from(setting: Setting) -> Self {
        use v1::ax25::option::Value as V;
        let value = match setting {
            Setting::Paclen(n) => V::Paclen(n.get()),
            Setting::Version(version) => V::Version(version.into()),
            Setting::Window(n) => V::Window(n.get()),
            Setting::N1(n) => V::N1(n.get()),
            Setting::N2(n) => V::N2(n.get().get().into()),
            Setting::T1(t) => V::T1(span(t.get())),
            Setting::T2(t) => V::T2(span(t)),
            Setting::T3(t) => V::T3(span(t.unwrap_or_default())),
            Setting::Idle(t) => V::Idle(span(t.unwrap_or_default())),
            Setting::Pid(pid) => V::Pid(u32::from(pid.0)),
            Setting::Compression(on) => V::Compression(on),
            Setting::EveryPid(on) => V::EveryPid(on),
            Setting::Stream(on) => V::Stream(on),
        };
        Self { value: Some(value) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Under {
    pub pid: u8,
    pub data: Bytes,
}

impl From<Under> for v1::ax25::Data {
    fn from(Under { pid, data }: Under) -> Self {
        Self { data, pid: Some(pid.into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pids(BTreeSet<ClientPid>);

impl Pids {
    pub fn new(pids: impl IntoIterator<Item = ClientPid>) -> Option<Self> {
        let pids: BTreeSet<_> = pids.into_iter().collect();
        (!pids.is_empty()).then_some(Self(pids))
    }

    pub fn iter(&self) -> impl Iterator<Item = ClientPid> + '_ {
        self.0.iter().copied()
    }

    pub fn contains(&self, pid: ClientPid) -> bool {
        self.0.contains(&pid)
    }

    fn parse(field: &str, wire: &[u32]) -> Result<Option<Self>, Malformed> {
        let mut pids = BTreeSet::new();
        for (at, &n) in wire.iter().enumerate() {
            let place = format!("{field}[{at}]");
            let pid = ClientPid::parse(&place, n)?;
            if !pids.insert(pid) {
                return Err(Malformed::new(&place, format!("{:#04X} is listed twice", pid.0)));
            }
        }
        Ok(Self::new(pids))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub pids: Pids,
    pub peers: Vec<station::Id>,
}

impl Listed {
    fn parse(pids: &[u32], peers: Vec<v1::ax25::Address>) -> Result<Option<Self>, Malformed> {
        match Pids::parse("pids", pids)? {
            Some(pids) => Ok(Some(Self { pids, peers: each(peers, "peers")? })),
            None if peers.is_empty() => Ok(None),
            None => Err(Malformed::new("peers", "the name lists no PID")),
        }
    }

    fn wire(self) -> (Vec<u32>, Vec<v1::ax25::Address>) {
        (self.pids.iter().map(|pid| u32::from(pid.0)).collect(), wires(self.peers))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub role: Role,
    pub ports: Vec<port::Name>,
}

impl Name {
    pub fn new(station: station::Pattern, ports: Vec<port::Name>) -> Self {
        Self { role: Role::Station { station, lists: None }, ports }
    }

    pub fn digipeater(id: station::Id, ports: Vec<port::Name>) -> Self {
        Self { role: Role::Digipeater(id), ports }
    }

    pub fn calls_only(id: station::Id, ports: Vec<port::Name>) -> Self {
        Self { role: Role::CallsOnly(id), ports }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Role {
    Station { station: station::Pattern, lists: Option<Listed> },
    Digipeater(station::Id),
    CallsOnly(station::Id),
}

fn whole_address(name: v1::ax25::Name, who: &str) -> Result<station::Id, Malformed> {
    let station: station::Pattern = required(name.station, "station")?;
    let Some(ssid) = station.ssid else {
        return Err(Malformed::new("station.ssid", format!("{who} names a whole address")));
    };
    if !name.pids.is_empty() {
        return Err(Malformed::new("pids", format!("{who} lists no PIDs")));
    }
    if !name.peers.is_empty() {
        return Err(Malformed::new("peers", format!("{who} names no peers")));
    }
    Ok(station::Id::new(station.callsign, ssid))
}

impl Role {
    fn parse(name: v1::ax25::Name) -> Result<Self, Malformed> {
        match (name.digipeater, name.calls_only) {
            (false, false) => Ok(Self::Station {
                station: required(name.station, "station")?,
                lists: Listed::parse(&name.pids, name.peers)?,
            }),
            (true, false) => whole_address(name, "a digipeater").map(Self::Digipeater),
            (false, true) => {
                whole_address(name, "an endpoint that only places calls").map(Self::CallsOnly)
            }
            (true, true) => Err(Malformed::new("calls_only", "a digipeater answers calls")),
        }
    }
}

impl TryFrom<v1::ax25::Name> for Name {
    type Error = Malformed;

    fn try_from(name: v1::ax25::Name) -> Result<Self, Malformed> {
        let ports = port_names("ports", &name.ports)?;
        Ok(Self { role: Role::parse(name)?, ports })
    }
}

impl From<Role> for v1::ax25::Name {
    fn from(role: Role) -> Self {
        match role {
            Role::Station { station, lists } => {
                let (pids, peers) = lists.map_or_else(Default::default, Listed::wire);
                Self { station: Some(station.into()), pids, peers, ..Self::default() }
            }
            Role::Digipeater(id) => {
                let station = Some(station::Pattern::from(id).into());
                Self { station, digipeater: true, ..Self::default() }
            }
            Role::CallsOnly(id) => {
                let station = Some(station::Pattern::from(id).into());
                Self { station, calls_only: true, ..Self::default() }
            }
        }
    }
}

impl From<Name> for v1::ax25::Name {
    fn from(name: Name) -> Self {
        let ports = name.ports.into_iter().map(String::from).collect();
        Self { ports, ..name.role.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Behalf {
    pub source: station::Id,
    pub behind: Vec<station::Id>,
}

impl Behalf {
    fn wire(self) -> (Option<v1::ax25::Address>, Vec<v1::ax25::Address>) {
        (Some(self.source.into()), wires(self.behind))
    }
}

fn path_and_behalf(
    via: Vec<v1::ax25::Address>,
    source: Option<v1::ax25::Address>,
    behind: Vec<v1::ax25::Address>,
) -> Result<(Path, Option<Behalf>), Malformed> {
    let via = Path::parse("via", via)?;
    let behind: Vec<station::Id> = each(behind, "behind")?;
    let Some(source) = optional(source, "source")? else {
        if behind.is_empty() {
            return Ok((via, None));
        }
        return Err(Malformed::new("behind", "the call names no source"));
    };
    let digipeaters = behind.len() + 1 + via.len();
    if digipeaters > DIGIPEATERS {
        let why = format!(
            "behind, the endpoint's address and via are {digipeaters} digipeaters, \
             more than {DIGIPEATERS}"
        );
        return Err(Malformed::new("behind", why));
    }
    Ok((via, Some(Behalf { source, behind })))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dial {
    pub destination: station::Id,
    pub ssid: Option<station::Ssid>,
    pub via: Path,
    pub port: Option<port::Name>,
    pub mode: Option<Mode>,
    pub options: Settings<Setting>,
    pub behalf: Option<Behalf>,
}

impl TryFrom<v1::ax25::Dial> for Dial {
    type Error = Malformed;

    fn try_from(dial: v1::ax25::Dial) -> Result<Self, Malformed> {
        let (via, behalf) = path_and_behalf(dial.via, dial.source, dial.behind)?;
        Ok(Self {
            destination: required(dial.destination, "destination")?,
            ssid: dial.ssid.map(ssid).transpose()?,
            via,
            port: dial.port.map(|port| port_name("port", &port)).transpose()?,
            mode: optional(dial.mode, "mode")?,
            options: Settings::parse("options", dial.options)?,
            behalf,
        })
    }
}

impl From<Dial> for v1::ax25::Dial {
    fn from(dial: Dial) -> Self {
        let (source, behind) = dial.behalf.map_or_else(Default::default, Behalf::wire);
        Self {
            destination: Some(dial.destination.into()),
            ssid: dial.ssid.map(ssid_number),
            via: dial.via.wire(),
            port: dial.port.map(String::from),
            mode: dial.mode.map(Into::into),
            options: dial.options.wire(),
            source,
            behind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    pub version: Option<Version>,
    pub modulus: Option<Modulus>,
    pub window: u32,
    pub n1: u32,
    pub paclen: u32,
    pub pid: u8,
    pub compression: bool,
}

impl TryFrom<v1::ax25::Effective> for Effective {
    type Error = Malformed;

    fn try_from(effective: v1::ax25::Effective) -> Result<Self, Malformed> {
        Ok(Self {
            version: Version::known(effective.version),
            modulus: modulus("modulus", effective.modulus).ok(),
            window: effective.window,
            n1: effective.n1,
            paclen: effective.paclen,
            pid: octet("pid", effective.pid)?,
            compression: effective.compression,
        })
    }
}

impl From<Effective> for v1::ax25::Effective {
    fn from(effective: Effective) -> Self {
        Self {
            version: effective.version.map(i32::from).unwrap_or_default(),
            modulus: effective.modulus.map(wire_modulus).unwrap_or_default(),
            window: effective.window,
            n1: effective.n1,
            paclen: effective.paclen,
            pid: u32::from(effective.pid),
            compression: effective.compression,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Attempt(Attempt),
    Negotiated(Effective),
    RepeatedBy(station::Id),
}

impl TryFrom<v1::ax25::Progress> for Progress {
    type Error = Malformed;

    fn try_from(progress: v1::ax25::Progress) -> Result<Self, Malformed> {
        use v1::ax25::progress::Progress as P;
        Ok(match progress.progress.ok_or_else(|| Malformed::absent("progress"))? {
            P::Attempt(attempt) => Self::Attempt(attempt.into()),
            P::Negotiated(effective) => Self::Negotiated(required(Some(effective), "negotiated")?),
            P::RepeatedBy(hop) => Self::RepeatedBy(required(Some(hop), "repeated_by")?),
        })
    }
}

impl From<Progress> for v1::ax25::Progress {
    fn from(progress: Progress) -> Self {
        use v1::ax25::progress::Progress as P;
        let progress = match progress {
            Progress::Attempt(attempt) => P::Attempt(attempt.into()),
            Progress::Negotiated(effective) => P::Negotiated(effective.into()),
            Progress::RepeatedBy(hop) => P::RepeatedBy(hop.into()),
        };
        Self { progress: Some(progress) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighborLink {
    pub neighbor: station::Id,
    pub port: port::Name,
    pub local: station::Id,
    pub via: Path,
    pub effective: Option<Effective>,
    pub round_trip: Option<Duration>,
    pub sequence: SequenceNumbers,
    pub call: Option<CallStatus>,
}

impl TryFrom<v1::ax25::NeighborLink> for NeighborLink {
    type Error = Malformed;

    fn try_from(link: v1::ax25::NeighborLink) -> Result<Self, Malformed> {
        let round_trip = link.round_trip.map(|trip| length("round_trip", Some(trip)));
        Ok(Self {
            neighbor: required(link.neighbor, "neighbor")?,
            port: port_name("port", &link.port)?,
            local: required(link.local, "local")?,
            via: Path::parse("via", link.via)?,
            effective: optional(link.effective, "effective")?,
            round_trip: round_trip.transpose()?,
            sequence: SequenceNumbers {
                send: octet("send_sequence", link.send_sequence)?,
                receive: octet("receive_sequence", link.receive_sequence)?,
                acknowledged: octet("acknowledged_sequence", link.acknowledged_sequence)?,
            },
            call: optional(link.call, "call")?,
        })
    }
}

impl From<NeighborLink> for v1::ax25::NeighborLink {
    fn from(link: NeighborLink) -> Self {
        Self {
            neighbor: Some(link.neighbor.into()),
            port: link.port.to_string(),
            local: Some(link.local.into()),
            via: link.via.wire(),
            effective: link.effective.map(Into::into),
            round_trip: link.round_trip.map(span),
            send_sequence: link.sequence.send.into(),
            receive_sequence: link.sequence.receive.into(),
            acknowledged_sequence: link.sequence.acknowledged.into(),
            call: link.call.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighborLinked {
    pub neighbor: station::Id,
    pub link: Link,
    pub local: station::Id,
}

impl TryFrom<v1::ax25::NeighborLinked> for NeighborLinked {
    type Error = Malformed;

    fn try_from(linked: v1::ax25::NeighborLinked) -> Result<Self, Malformed> {
        Ok(Self {
            neighbor: required(linked.neighbor, "neighbor")?,
            link: required(linked.link, "link")?,
            local: required(linked.local, "local")?,
        })
    }
}

impl From<NeighborLinked> for v1::ax25::NeighborLinked {
    fn from(linked: NeighborLinked) -> Self {
        Self {
            neighbor: Some(linked.neighbor.into()),
            link: Some(linked.link.into()),
            local: Some(linked.local.into()),
        }
    }
}

fn either_side(
    via: Vec<v1::ax25::Address>,
    behind: Vec<v1::ax25::Address>,
) -> Result<(Path, Path), Malformed> {
    Ok((Path::parse("via", via)?, Path::parse("behind", behind)?))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub remote: station::Id,
    pub local: station::Id,
    pub via: Path,
    pub link: Link,
    pub version: Option<Version>,
    pub rides_link: bool,
    pub pid: ClientPid,
    pub behind: Path,
}

impl TryFrom<v1::ax25::Caller> for Caller {
    type Error = Malformed;

    fn try_from(caller: v1::ax25::Caller) -> Result<Self, Malformed> {
        let (remote, local) = required_pair(caller.remote, caller.local)?;
        let (via, behind) = either_side(caller.via, caller.behind)?;
        Ok(Self {
            remote,
            local,
            via,
            link: required(caller.link, "link")?,
            version: Version::known(caller.version),
            rides_link: caller.rides_link,
            pid: ClientPid::parse("pid", caller.pid)?,
            behind,
        })
    }
}

impl From<Caller> for v1::ax25::Caller {
    fn from(caller: Caller) -> Self {
        Self {
            remote: Some(caller.remote.into()),
            local: Some(caller.local.into()),
            via: caller.via.wire(),
            link: Some(caller.link.into()),
            version: caller.version.map(i32::from).unwrap_or_default(),
            rides_link: caller.rides_link,
            pid: u32::from(caller.pid.0),
            behind: caller.behind.wire(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Established {
    pub remote: station::Id,
    pub local: station::Id,
    pub via: Path,
    pub effective: Effective,
    pub largest_packet: u32,
    pub link: Link,
}

impl TryFrom<v1::ax25::Established> for Established {
    type Error = Malformed;

    fn try_from(established: v1::ax25::Established) -> Result<Self, Malformed> {
        let (remote, local) = required_pair(established.remote, established.local)?;
        Ok(Self {
            remote,
            local,
            via: Path::parse("via", established.via)?,
            effective: required(established.effective, "effective")?,
            largest_packet: established.largest_packet,
            link: required(established.link, "link")?,
        })
    }
}

impl From<Established> for v1::ax25::Established {
    fn from(established: Established) -> Self {
        Self {
            remote: Some(established.remote.into()),
            local: Some(established.local.into()),
            via: established.via.wire(),
            effective: Some(established.effective.into()),
            largest_packet: established.largest_packet,
            link: Some(established.link.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallStatus {
    pub t1_left: Option<Duration>,
    pub t2_left: Option<Duration>,
    pub t3_left: Option<Duration>,
    pub idle_left: Option<Duration>,
    pub tries: u32,
}

impl TryFrom<v1::ax25::CallStatus> for CallStatus {
    type Error = Malformed;

    fn try_from(status: v1::ax25::CallStatus) -> Result<Self, Malformed> {
        Ok(Self {
            t1_left: time_left("t1_left", status.t1_left)?,
            t2_left: time_left("t2_left", status.t2_left)?,
            t3_left: time_left("t3_left", status.t3_left)?,
            idle_left: time_left("idle_left", status.idle_left)?,
            tries: status.tries,
        })
    }
}

impl From<CallStatus> for v1::ax25::CallStatus {
    fn from(status: CallStatus) -> Self {
        Self {
            t1_left: status.t1_left.map(span),
            t2_left: status.t2_left.map(span),
            t3_left: status.t3_left.map(span),
            idle_left: status.idle_left.map(span),
            tries: status.tries,
        }
    }
}

reasons! {
    NotConnected = v1::ax25::not_connected::Reason {
        Refused = "busy",
        TimedOut = "timed out",
        FrameReject = "frame reject",
    }
    Ended = v1::ax25::ended::Reason {
        Disconnected = "disconnected",
        DmAllAcknowledged = "disconnected",
        Reset = "reset",
        TimedOut = "timed out",
        FrameReject = "frame reject",
        Shutdown = "shut down",
        ShutdownUnacknowledged = "shut down, unacknowledged",
    }
    Restarted = v1::ax25::restarted::Reason {
        Remote = "by remote",
        FrameReject = "frame reject",
    }
    Refusal = v1::ax25::refusal::Reason {
        DisconnectedMode = "DM",
        FrameReject = "FRMR",
    }
    Lost = v1::ax25::lost::Reason {
        Reassembly = "reassembly failed",
        Decompression = "decompression failed",
        BoundExceeded = "bound exceeded",
        Interleaved = "batch interleaved",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Send {
    pub port: port::Name,
    pub source: station::Id,
    pub destination: station::Id,
    pub via: Path,
    pub pid: ClientPid,
    pub info: Bytes,
    pub mode: Option<Mode>,
}

impl TryFrom<v1::ax25::Send> for Send {
    type Error = Malformed;

    fn try_from(send: v1::ax25::Send) -> Result<Self, Malformed> {
        Ok(Self {
            port: port_name("port", &send.port)?,
            source: required(send.source, "source")?,
            destination: required(send.destination, "destination")?,
            via: Path::parse("via", send.via)?,
            pid: ClientPid::parse("pid", send.pid)?,
            info: send.info,
            mode: optional(send.mode, "mode")?,
        })
    }
}

impl From<Send> for v1::ax25::Send {
    fn from(send: Send) -> Self {
        Self {
            port: send.port.into(),
            source: Some(send.source.into()),
            destination: Some(send.destination.into()),
            via: send.via.wire(),
            pid: u32::from(send.pid.0),
            info: send.info,
            mode: send.mode.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRaw {
    pub port: port::Name,
    pub frame: Frame,
    pub mode: Option<Mode>,
}

impl TryFrom<v1::ax25::SendRaw> for SendRaw {
    type Error = Malformed;

    fn try_from(send: v1::ax25::SendRaw) -> Result<Self, Malformed> {
        Ok(Self {
            port: port_name("port", &send.port)?,
            frame: required(send.frame, "frame")?,
            mode: optional(send.mode, "mode")?,
        })
    }
}

impl From<SendRaw> for v1::ax25::SendRaw {
    fn from(send: SendRaw) -> Self {
        Self {
            port: send.port.into(),
            frame: Some(send.frame.into()),
            mode: send.mode.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Test {
    pub port: port::Name,
    pub source: station::Id,
    pub destination: station::Id,
    pub via: Path,
    pub info: Bytes,
    pub mode: Option<Mode>,
}

impl TryFrom<v1::ax25::TestRequest> for Test {
    type Error = Malformed;

    fn try_from(test: v1::ax25::TestRequest) -> Result<Self, Malformed> {
        Ok(Self {
            port: port_name("port", &test.port)?,
            source: required(test.source, "source")?,
            destination: required(test.destination, "destination")?,
            via: Path::parse("via", test.via)?,
            info: test.info,
            mode: optional(test.mode, "mode")?,
        })
    }
}

impl From<Test> for v1::ax25::TestRequest {
    fn from(test: Test) -> Self {
        Self {
            port: test.port.into(),
            source: Some(test.source.into()),
            destination: Some(test.destination.into()),
            via: test.via.wire(),
            info: test.info,
            mode: test.mode.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tested {
    pub info: Bytes,
    pub reception: Option<Reception>,
    pub elapsed: Duration,
}

impl TryFrom<v1::ax25::TestReply> for Tested {
    type Error = Malformed;

    fn try_from(reply: v1::ax25::TestReply) -> Result<Self, Malformed> {
        Ok(Self {
            info: reply.info,
            reception: reply.reception.map(Into::into),
            elapsed: length("elapsed", reply.elapsed)?,
        })
    }
}

impl From<Tested> for v1::ax25::TestReply {
    fn from(tested: Tested) -> Self {
        Self {
            info: tested.info,
            reception: tested.reception.map(Into::into),
            elapsed: Some(span(tested.elapsed)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub port: port::Name,
    pub source: station::Id,
    pub destination: station::Id,
    pub via: Path,
    pub mode: Option<Mode>,
}

impl TryFrom<v1::ax25::QueryRequest> for Query {
    type Error = Malformed;

    fn try_from(query: v1::ax25::QueryRequest) -> Result<Self, Malformed> {
        Ok(Self {
            port: port_name("port", &query.port)?,
            source: required(query.source, "source")?,
            destination: required(query.destination, "destination")?,
            via: Path::parse("via", query.via)?,
            mode: optional(query.mode, "mode")?,
        })
    }
}

impl From<Query> for v1::ax25::QueryRequest {
    fn from(query: Query) -> Self {
        Self {
            port: query.port.into(),
            source: Some(query.source.into()),
            destination: Some(query.destination.into()),
            via: query.via.wire(),
            mode: query.mode.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parameters {
    pub functions: Option<Functions>,
    pub receive_info: Option<u16>,
    pub receive_window: Option<u8>,
    pub t1: Option<Duration>,
    pub n2: Option<u8>,
    pub compression: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Functions(HdlcOptions);

impl Functions {
    const NEGOTIABLE: HdlcOptions = HdlcOptions::REJ
        .union(HdlcOptions::SREJ)
        .union(HdlcOptions::SREJ_MULTIFRAME)
        .union(HdlcOptions::MOD8)
        .union(HdlcOptions::MOD128)
        .union(HdlcOptions::SEGMENTER);

    pub fn of(options: HdlcOptions) -> Self {
        Self(options.intersection(Self::NEGOTIABLE))
    }

    pub fn options(self) -> HdlcOptions {
        self.0
    }
}

impl From<Named> for Parameters {
    fn from(named: Named) -> Self {
        Self {
            functions: named.hdlc_options.map(Functions::of),
            receive_info: named.i_field_length_rx,
            receive_window: named.window_size_rx,
            t1: named.ack_timer_ms.map(|ms| Duration::from_millis(ms.into())),
            n2: named.retries,
            compression: named.can_compress,
        }
    }
}

impl From<v1::ax25::Functions> for Functions {
    fn from(functions: v1::ax25::Functions) -> Self {
        let named = [
            (functions.reject, HdlcOptions::REJ),
            (functions.selective_reject, HdlcOptions::SREJ),
            (functions.multiframe_selective_reject, HdlcOptions::SREJ_MULTIFRAME),
            (functions.modulo_8, HdlcOptions::MOD8),
            (functions.modulo_128, HdlcOptions::MOD128),
            (functions.segmenter, HdlcOptions::SEGMENTER),
        ];
        Self(
            named.into_iter().filter(|(is_named, _)| *is_named).map(|(_, option)| option).collect(),
        )
    }
}

impl From<Functions> for v1::ax25::Functions {
    fn from(Functions(options): Functions) -> Self {
        Self {
            reject: options.contains(HdlcOptions::REJ),
            selective_reject: options.contains(HdlcOptions::SREJ),
            multiframe_selective_reject: options.contains(HdlcOptions::SREJ_MULTIFRAME),
            modulo_8: options.contains(HdlcOptions::MOD8),
            modulo_128: options.contains(HdlcOptions::MOD128),
            segmenter: options.contains(HdlcOptions::SEGMENTER),
        }
    }
}

impl TryFrom<v1::ax25::Parameters> for Parameters {
    type Error = Malformed;

    fn try_from(named: v1::ax25::Parameters) -> Result<Self, Malformed> {
        let receive_info = named.receive_info.map(|octets| {
            let why = || Malformed::new("receive_info", format!("{octets} is not 0 to 65535"));
            u16::try_from(octets).map_err(|_| why())
        });
        Ok(Self {
            functions: named.functions.map(Into::into),
            receive_info: receive_info.transpose()?,
            receive_window: named.receive_window.map(|k| octet("receive_window", k)).transpose()?,
            t1: time_left("t1", named.t1)?,
            n2: named.n2.map(|n2| octet("n2", n2)).transpose()?,
            compression: named.compression,
        })
    }
}

impl From<Parameters> for v1::ax25::Parameters {
    fn from(parameters: Parameters) -> Self {
        Self {
            functions: parameters.functions.map(Into::into),
            receive_info: parameters.receive_info.map(Into::into),
            receive_window: parameters.receive_window.map(Into::into),
            t1: parameters.t1.map(span),
            n2: parameters.n2.map(Into::into),
            compression: parameters.compression,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XidAnswer {
    Named(Parameters),
    Refused(Refusal),
    Unreadable(Bytes),
}

impl TryFrom<v1::ax25::query_reply::Answer> for XidAnswer {
    type Error = Malformed;

    fn try_from(answer: v1::ax25::query_reply::Answer) -> Result<Self, Malformed> {
        use v1::ax25::query_reply::Answer;
        Ok(match answer {
            Answer::Named(named) => Self::Named(required(Some(named), "named")?),
            Answer::Refused(refusal) => Self::Refused(refusal.reason.into()),
            Answer::Unreadable(unreadable) => Self::Unreadable(unreadable.info),
        })
    }
}

impl From<XidAnswer> for v1::ax25::query_reply::Answer {
    fn from(answer: XidAnswer) -> Self {
        match answer {
            XidAnswer::Named(named) => Self::Named(named.into()),
            XidAnswer::Refused(refusal) => {
                Self::Refused(v1::ax25::Refusal { reason: refusal.into() })
            }
            XidAnswer::Unreadable(info) => Self::Unreadable(v1::ax25::Unreadable { info }),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Queried {
    pub answer: XidAnswer,
    pub reception: Option<Reception>,
    pub elapsed: Duration,
}

impl TryFrom<v1::ax25::QueryReply> for Queried {
    type Error = Malformed;

    fn try_from(reply: v1::ax25::QueryReply) -> Result<Self, Malformed> {
        Ok(Self {
            answer: reply.answer.ok_or_else(|| Malformed::absent("answer"))?.try_into()?,
            reception: reply.reception.map(Into::into),
            elapsed: length("elapsed", reply.elapsed)?,
        })
    }
}

impl From<Queried> for v1::ax25::QueryReply {
    fn from(queried: Queried) -> Self {
        Self {
            answer: Some(queried.answer.into()),
            reception: queried.reception.map(Into::into),
            elapsed: Some(span(queried.elapsed)),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Received {
    pub port: port::Name,
    pub at: jiff::Timestamp,
    pub source: station::Id,
    pub destination: station::Id,
    pub via: Vec<Hop>,
    pub pid: u8,
    pub command: bool,
    pub poll: bool,
    pub info: Bytes,
    pub reception: Option<Reception>,
}

impl TryFrom<v1::ax25::Received> for Received {
    type Error = Malformed;

    fn try_from(received: v1::ax25::Received) -> Result<Self, Malformed> {
        Ok(Self {
            port: port_name("port", &received.port)?,
            at: moment("at", received.at)?,
            source: required(received.source, "source")?,
            destination: required(received.destination, "destination")?,
            via: each(received.via, "via")?,
            pid: octet("pid", received.pid)?,
            command: received.command,
            poll: received.poll,
            info: received.info,
            reception: received.reception.map(Into::into),
        })
    }
}

impl From<Received> for v1::ax25::Received {
    fn from(received: Received) -> Self {
        Self {
            port: received.port.into(),
            at: Some(crate::time::wire_timestamp(received.at)),
            source: Some(received.source.into()),
            destination: Some(received.destination.into()),
            via: wires(received.via),
            pid: u32::from(received.pid),
            command: received.command,
            poll: received.poll,
            info: received.info,
            reception: received.reception.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Discarded {
    pub count: u64,
    pub bytes: u64,
}

impl From<v1::ax25::Discarded> for Discarded {
    fn from(discarded: v1::ax25::Discarded) -> Self {
        Self { count: discarded.count, bytes: discarded.bytes }
    }
}

impl From<Discarded> for v1::ax25::Discarded {
    fn from(discarded: Discarded) -> Self {
        Self { count: discarded.count, bytes: discarded.bytes }
    }
}
