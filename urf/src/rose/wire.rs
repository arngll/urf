// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;

use crate::ax25::wire::NeighborLinked;
use crate::packet::wire::{
    Bounded, LARGEST_PACKET, Malformed, Settings, Via, duration, moment, octet, optional, options,
    port_name, reasons, required, required_pair, span, time_left,
};
use crate::rose::codec::packet::{self, Lci};
use crate::rose::{Address, Addresses, Digit, Prefix};
use crate::station;
use crate::station::wire::NeighborOptions;
use crate::{port, time};

pub const DIGIPEATERS: usize = 6;

pub type Path = Via<DIGIPEATERS>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Digipeaters {
    called: Path,
    calling: Path,
}

impl Digipeaters {
    pub const DIRECT: Self = Self::called_side(Path::DIRECT);

    pub const fn called_side(called: Path) -> Self {
        Self { called, calling: Path::DIRECT }
    }

    pub fn with_calling_side(self, calling: Path) -> Option<Self> {
        (self.called.len() + calling.len() <= DIGIPEATERS).then_some(Self { calling, ..self })
    }

    fn parse(
        via: Vec<v1::ax25::Address>,
        calling_via: Vec<v1::ax25::Address>,
    ) -> Result<Self, Malformed> {
        let called = Path::parse("via", via)?;
        let calling = Path::parse("calling_via", calling_via)?;
        let (on_called, on_calling) = (called.len(), calling.len());
        Self::called_side(called).with_calling_side(calling).ok_or_else(|| {
            let why =
                format!("{on_calling} and the {on_called} of via are more than {DIGIPEATERS}");
            Malformed::new("calling_via", why)
        })
    }

    pub fn called(&self) -> &Path {
        &self.called
    }

    pub fn calling(&self) -> &Path {
        &self.calling
    }
}

const DNIC_DIGITS: usize = 4;
const TIMER_LEAST: Duration = Duration::from_secs(1);
pub const TIMER_MOST: Duration = Duration::from_secs(3600);
pub const IDLE_MOST: Duration = Duration::from_secs(86_400);

impl TryFrom<v1::rose::Address> for Address {
    type Error = Malformed;

    fn try_from(address: v1::rose::Address) -> Result<Self, Malformed> {
        Ok(Self::from_parts(digits("dnic", &address.dnic)?, digits("number", &address.number)?))
    }
}

fn digits<const N: usize>(field: &str, text: &str) -> Result<[Digit; N], Malformed> {
    let refused = || Malformed::new(field, format!("{text:?} is not {N} digits"));
    let digits: Vec<Digit> =
        text.bytes().map(Digit::of_ascii).collect::<Option<_>>().ok_or_else(refused)?;
    digits.try_into().map_err(|_| refused())
}

impl From<Address> for v1::rose::Address {
    fn from(address: Address) -> Self {
        let digits = address.digits();
        let (dnic, number) = digits.split_at(DNIC_DIGITS);
        Self { dnic: dnic.to_owned(), number: number.to_owned() }
    }
}

pub use v1::rose::OptionName;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Station {
    pub address: Address,
    pub ax25: station::Id,
}

impl TryFrom<v1::rose::Station> for Station {
    type Error = Malformed;

    fn try_from(station: v1::rose::Station) -> Result<Self, Malformed> {
        Ok(Self {
            address: required(station.address, "address")?,
            ax25: required(station.ax25, "ax25")?,
        })
    }
}

impl From<Station> for v1::rose::Station {
    fn from(station: Station) -> Self {
        Self { address: Some(station.address.into()), ax25: Some(station.ax25.into()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Party {
    pub address: Address,
    pub ax25: Option<station::Id>,
}

impl From<Station> for Party {
    fn from(station: Station) -> Self {
        Self { address: station.address, ax25: Some(station.ax25) }
    }
}

impl TryFrom<v1::rose::Station> for Party {
    type Error = Malformed;

    fn try_from(party: v1::rose::Station) -> Result<Self, Malformed> {
        Ok(Self {
            address: required(party.address, "address")?,
            ax25: optional(party.ax25, "ax25")?,
        })
    }
}

impl From<Party> for v1::rose::Station {
    fn from(party: Party) -> Self {
        Self { address: Some(party.address.into()), ax25: party.ax25.map(Into::into) }
    }
}

pub const USER_DATA_MOST: usize = 16;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserData(Bytes);

impl UserData {
    pub fn new(data: Bytes) -> Option<Self> {
        (data.len() <= USER_DATA_MOST).then_some(Self(data))
    }

    fn parse(field: &str, data: Bytes) -> Result<Self, Malformed> {
        let length = data.len();
        Self::new(data).ok_or_else(|| {
            Malformed::new(
                field,
                format!("{length} bytes is more than the {USER_DATA_MOST} of call user data"),
            )
        })
    }
}

impl std::ops::Deref for UserData {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl From<UserData> for Bytes {
    fn from(data: UserData) -> Self {
        data.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Identifiers(BTreeSet<u8>);

impl Identifiers {
    pub fn new(identifiers: impl IntoIterator<Item = u8>) -> Option<Self> {
        let identifiers: BTreeSet<u8> = identifiers.into_iter().collect();
        (!identifiers.is_empty()).then_some(Self(identifiers))
    }

    pub fn iter(&self) -> impl Iterator<Item = u8> + '_ {
        self.0.iter().copied()
    }

    fn parse(wire: &[u32]) -> Result<Option<Self>, Malformed> {
        let mut identifiers = BTreeSet::new();
        for (at, &n) in wire.iter().enumerate() {
            let place = format!("identifiers[{at}]");
            let identifier = octet(&place, n)?;
            if !identifiers.insert(identifier) {
                return Err(Malformed::new(&place, format!("{identifier:#04X} is listed twice")));
            }
        }
        Ok(Self::new(identifiers))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Name {
    Station { address: Address, ax25: Option<station::Id>, identifiers: Option<Identifiers> },
    CallsOnly(Station),
}

impl Name {
    pub fn new(Station { address, ax25 }: Station) -> Self {
        Self::Station { address, ax25: Some(ax25), identifiers: None }
    }

    pub fn address(&self) -> Address {
        match *self {
            Self::Station { address, .. } | Self::CallsOnly(Station { address, .. }) => address,
        }
    }

    pub fn ax25(&self) -> Option<station::Id> {
        match *self {
            Self::Station { ax25, .. } => ax25,
            Self::CallsOnly(Station { ax25, .. }) => Some(ax25),
        }
    }
}

impl TryFrom<v1::rose::Name> for Name {
    type Error = Malformed;

    fn try_from(name: v1::rose::Name) -> Result<Self, Malformed> {
        let address = required(name.address, "address")?;
        let identifiers = Identifiers::parse(&name.identifiers)?;
        if !name.calls_only {
            return Ok(Self::Station { address, ax25: optional(name.ax25, "ax25")?, identifiers });
        }
        if identifiers.is_some() {
            let why = "an endpoint that only places calls lists no identifiers";
            return Err(Malformed::new("identifiers", why));
        }
        Ok(Self::CallsOnly(Station { address, ax25: required(name.ax25, "ax25")? }))
    }
}

impl From<Name> for v1::rose::Name {
    fn from(name: Name) -> Self {
        let (address, ax25) = (Some(name.address().into()), name.ax25().map(Into::into));
        match name {
            Name::Station { identifiers, .. } => {
                let identifiers = identifiers
                    .map_or_else(Vec::new, |listed| listed.iter().map(u32::from).collect());
                Self { address, ax25, identifiers, calls_only: false }
            }
            Name::CallsOnly(_) => Self { address, ax25, identifiers: Vec::new(), calls_only: true },
        }
    }
}

pub type FarEnds = BTreeMap<Prefix, BTreeSet<Workaround>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub ax25: station::Id,
    pub address: Address,
    pub coverage: Vec<Address>,
    pub far_ends: FarEnds,
}

impl Node {
    pub fn all_addresses(&self) -> Addresses {
        Addresses::new(self.address, self.coverage.clone())
    }
}

impl TryFrom<v1::rose::Node> for Node {
    type Error = Malformed;

    fn try_from(node: v1::rose::Node) -> Result<Self, Malformed> {
        let ax25 = required(node.ax25, "ax25")?;
        let (address, coverage) = node_addresses(node.addresses)?;
        let far_ends: Vec<FarEnd> = crate::packet::wire::each(node.far_ends, "far_ends")?;
        let far_ends = far_ends.into_iter().map(<(Prefix, BTreeSet<Workaround>)>::from).collect();
        Ok(Self { ax25, address, coverage, far_ends })
    }
}

fn node_addresses(given: Vec<v1::rose::Address>) -> Result<(Address, Vec<Address>), Malformed> {
    let mut addresses = crate::packet::wire::each(given, "addresses")?.into_iter();
    let address = addresses.next().ok_or_else(|| Malformed::absent("addresses"))?;
    Ok((address, addresses.collect()))
}

impl From<Node> for v1::rose::Node {
    fn from(node: Node) -> Self {
        let addresses = std::iter::once(node.address).chain(node.coverage);
        Self {
            ax25: Some(node.ax25.into()),
            addresses: crate::packet::wire::wires(addresses),
            far_ends: crate::packet::wire::wires(node.far_ends.into_iter().map(FarEnd::from)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FarEnd {
    pub prefix: Prefix,
    pub options: BTreeSet<Workaround>,
}

impl From<(Prefix, BTreeSet<Workaround>)> for FarEnd {
    fn from((prefix, options): (Prefix, BTreeSet<Workaround>)) -> Self {
        Self { prefix, options }
    }
}

impl From<FarEnd> for (Prefix, BTreeSet<Workaround>) {
    fn from(far_end: FarEnd) -> Self {
        (far_end.prefix, far_end.options)
    }
}

impl TryFrom<v1::rose::FarEnd> for FarEnd {
    type Error = Malformed;

    fn try_from(far_end: v1::rose::FarEnd) -> Result<Self, Malformed> {
        let address: Address = required(far_end.prefix, "prefix")?;
        let digits: Bounded<0, 10> = Bounded::parse("digits", far_end.digits)?;
        Ok(Self {
            prefix: address.prefix(digits.get()),
            options: options("options", &far_end.options, Workaround::known)?,
        })
    }
}

impl From<FarEnd> for v1::rose::FarEnd {
    fn from(FarEnd { prefix, options }: FarEnd) -> Self {
        Self {
            prefix: Some(prefix.address().into()),
            digits: prefix.digits(),
            options: options.into_iter().map(i32::from).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub prefix: Address,
    pub digits: Bounded<0, 10>,
    pub neighbor: station::Id,
    pub port: port::Name,
}

impl Route {
    fn counted(&self) -> Prefix {
        self.prefix.prefix(self.digits.get())
    }

    pub(crate) fn is_alternate_of(&self, other: &Self) -> bool {
        self.counted() == other.counted()
    }

    pub fn same_as(&self, other: &Self) -> bool {
        self.is_alternate_of(other) && (self.neighbor, &self.port) == (other.neighbor, &other.port)
    }
}

impl TryFrom<v1::rose::Route> for Route {
    type Error = Malformed;

    fn try_from(route: v1::rose::Route) -> Result<Self, Malformed> {
        Ok(Self {
            prefix: required(route.prefix, "prefix")?,
            digits: Bounded::parse("digits", route.digits)?,
            neighbor: required(route.neighbor, "neighbor")?,
            port: port_name("port", &route.port)?,
        })
    }
}

impl From<Route> for v1::rose::Route {
    fn from(route: Route) -> Self {
        Self {
            prefix: Some(route.prefix.into()),
            digits: route.digits.get(),
            neighbor: Some(route.neighbor.into()),
            port: route.port.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NamedNode {
    pub ax25: station::Id,
    pub address: Address,
}

impl TryFrom<v1::rose::NamedNode> for NamedNode {
    type Error = Malformed;

    fn try_from(node: v1::rose::NamedNode) -> Result<Self, Malformed> {
        Ok(Self { ax25: required(node.ax25, "ax25")?, address: required(node.address, "address")? })
    }
}

impl From<NamedNode> for v1::rose::NamedNode {
    fn from(node: NamedNode) -> Self {
        Self { address: Some(node.address.into()), ax25: Some(node.ax25.into()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::EnumIter)]
#[strum(serialize_all = "UPPERCASE")]
pub enum Role {
    Dte,
    Dce,
}

impl Role {
    fn parse(field: &str, role: i32) -> Result<Self, Malformed> {
        match v1::rose::Role::try_from(role) {
            Ok(v1::rose::Role::Dte) => Ok(Self::Dte),
            Ok(v1::rose::Role::Dce) => Ok(Self::Dce),
            Ok(v1::rose::Role::Unspecified) => Err(Malformed::absent(field)),
            Err(_) => Err(Malformed::new(field, format!("{role} is no role"))),
        }
    }
}

impl From<Role> for i32 {
    fn from(role: Role) -> Self {
        match role {
            Role::Dte => v1::rose::Role::Dte.into(),
            Role::Dce => v1::rose::Role::Dce.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NeighborState {
    pub restarted: bool,
    pub role: Role,
    pub restart_again_in: Option<Duration>,
    pub out_of_order_for: Option<Duration>,
    pub calls: u32,
}

impl TryFrom<v1::rose::NeighborState> for NeighborState {
    type Error = Malformed;

    fn try_from(state: v1::rose::NeighborState) -> Result<Self, Malformed> {
        Ok(Self {
            restarted: state.restarted,
            role: Role::parse("role", state.role)?,
            restart_again_in: time_left("restart_again_in", state.restart_again_in)?,
            out_of_order_for: time_left("out_of_order_for", state.out_of_order_for)?,
            calls: state.calls,
        })
    }
}

impl From<NeighborState> for v1::rose::NeighborState {
    fn from(state: NeighborState) -> Self {
        Self {
            restarted: state.restarted,
            role: state.role.into(),
            restart_again_in: state.restart_again_in.map(span),
            out_of_order_for: state.out_of_order_for.map(span),
            calls: state.calls,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumIter)]
pub enum CallState {
    AwaitingCallAccepted,
    DataTransfer,
    AwaitingClearConfirmation,
    AwaitingResetConfirmation,
}

impl CallState {
    fn parse(field: &str, state: i32) -> Result<Self, Malformed> {
        use v1::rose::CallState as W;
        match W::try_from(state) {
            Ok(W::AwaitingCallAccepted) => Ok(Self::AwaitingCallAccepted),
            Ok(W::DataTransfer) => Ok(Self::DataTransfer),
            Ok(W::AwaitingClearConfirmation) => Ok(Self::AwaitingClearConfirmation),
            Ok(W::AwaitingResetConfirmation) => Ok(Self::AwaitingResetConfirmation),
            Ok(W::Unspecified) => Err(Malformed::absent(field)),
            Err(_) => Err(Malformed::new(field, format!("{state} is no state of a call"))),
        }
    }
}

impl From<CallState> for i32 {
    fn from(state: CallState) -> Self {
        use v1::rose::CallState as W;
        let state = match state {
            CallState::AwaitingCallAccepted => W::AwaitingCallAccepted,
            CallState::DataTransfer => W::DataTransfer,
            CallState::AwaitingClearConfirmation => W::AwaitingClearConfirmation,
            CallState::AwaitingResetConfirmation => W::AwaitingResetConfirmation,
        };
        state.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallStatus {
    pub state: CallState,
    pub timer_left: Option<Duration>,
    pub idle_left: Option<Duration>,
}

impl TryFrom<v1::rose::CallStatus> for CallStatus {
    type Error = Malformed;

    fn try_from(status: v1::rose::CallStatus) -> Result<Self, Malformed> {
        Ok(Self {
            state: CallState::parse("state", status.state)?,
            timer_left: time_left("timer_left", status.timer_left)?,
            idle_left: time_left("idle_left", status.idle_left)?,
        })
    }
}

impl From<CallStatus> for v1::rose::CallStatus {
    fn from(status: CallStatus) -> Self {
        Self {
            state: status.state.into(),
            timer_left: status.timer_left.map(span),
            idle_left: status.idle_left.map(span),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchedSide {
    pub neighbor: station::Id,
    pub port: port::Name,
    pub lci: Lci,
    pub station: Party,
}

impl TryFrom<v1::rose::SwitchedSide> for SwitchedSide {
    type Error = Malformed;

    fn try_from(side: v1::rose::SwitchedSide) -> Result<Self, Malformed> {
        Ok(Self {
            neighbor: required(side.neighbor, "neighbor")?,
            port: port_name("port", &side.port)?,
            lci: channel("lci", side.lci)?,
            station: required(side.station, "station")?,
        })
    }
}

impl From<SwitchedSide> for v1::rose::SwitchedSide {
    fn from(side: SwitchedSide) -> Self {
        Self {
            neighbor: Some(side.neighbor.into()),
            port: side.port.to_string(),
            lci: side.lci.value().into(),
            station: Some(side.station.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchedCall {
    pub calling: Option<SwitchedSide>,
    pub called: Option<SwitchedSide>,
    pub since: jiff::Timestamp,
}

impl TryFrom<v1::rose::SwitchedCall> for SwitchedCall {
    type Error = Malformed;

    fn try_from(call: v1::rose::SwitchedCall) -> Result<Self, Malformed> {
        if call.calling.is_none() && call.called.is_none() {
            return Err(Malformed::absent("calling"));
        }
        Ok(Self {
            calling: optional(call.calling, "calling")?,
            called: optional(call.called, "called")?,
            since: moment("since", call.since)?,
        })
    }
}

impl From<SwitchedCall> for v1::rose::SwitchedCall {
    fn from(call: SwitchedCall) -> Self {
        Self {
            calling: call.calling.map(Into::into),
            called: call.called.map(Into::into),
            since: Some(time::wire_timestamp(call.since)),
        }
    }
}

fn channel(field: &str, lci: u32) -> Result<Lci, Malformed> {
    let parsed = u16::try_from(lci).ok().and_then(|lci| Lci::try_from(lci).ok());
    parsed.ok_or_else(|| Malformed::new(field, format!("{lci} is not 0 to 4095")))
}

fn random_number(number: Option<u32>) -> Result<Option<u16>, Malformed> {
    let Some(number) = number else { return Ok(None) };
    let parsed = u16::try_from(number)
        .map_err(|_| Malformed::new("random_number", format!("{number} is not 0 to 65535")))?;
    Ok(Some(parsed))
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
    LongDataPackets,
    MessagePerPacket,
    #[strum(serialize = "nointerrupts")]
    NoInterrupts,
    ResendAfterReset,
    ConfirmsCollisions,
}

impl Workaround {
    pub(crate) fn known(n: i32) -> Option<Self> {
        match v1::rose::Workaround::try_from(n).ok()? {
            v1::rose::Workaround::Unspecified => None,
            v1::rose::Workaround::LongDataPackets => Some(Self::LongDataPackets),
            v1::rose::Workaround::MessagePerPacket => Some(Self::MessagePerPacket),
            v1::rose::Workaround::NoInterrupts => Some(Self::NoInterrupts),
            v1::rose::Workaround::ResendAfterReset => Some(Self::ResendAfterReset),
            v1::rose::Workaround::ConfirmsCollisions => Some(Self::ConfirmsCollisions),
        }
    }
}

impl From<Workaround> for i32 {
    fn from(option: Workaround) -> Self {
        let wire = match option {
            Workaround::LongDataPackets => v1::rose::Workaround::LongDataPackets,
            Workaround::MessagePerPacket => v1::rose::Workaround::MessagePerPacket,
            Workaround::NoInterrupts => v1::rose::Workaround::NoInterrupts,
            Workaround::ResendAfterReset => v1::rose::Workaround::ResendAfterReset,
            Workaround::ConfirmsCollisions => v1::rose::Workaround::ConfirmsCollisions,
        };
        wire.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotForAFarEnd {
    #[error("no such option")]
    Unknown,
    #[error("a neighbor's option, not a prefix's")]
    Neighbors,
}

impl Workaround {
    pub fn for_a_far_end(name: &str) -> Result<Self, NotForAFarEnd> {
        name.parse().map_err(|_| match NeighborOptions::default().add_named(name) {
            Ok(()) => NotForAFarEnd::Neighbors,
            Err(_) => NotForAFarEnd::Unknown,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    T1(Duration),
    T2(Duration),
    T3(Duration),
    Idle(Option<Duration>),
    Paclen(Bounded<1, LARGEST_PACKET>),
    HoldBack(Duration),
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
            Self::T1(_) => N::T1,
            Self::T2(_) => N::T2,
            Self::T3(_) => N::T3,
            Self::Idle(_) => N::Idle,
            Self::Paclen(_) => N::Paclen,
            Self::HoldBack(_) => N::HoldBack,
            Self::Stream(_) => N::Stream,
        }
    }
}

fn idle(wire: prost_types::Duration) -> Result<Option<Duration>, Malformed> {
    let idle = duration("idle", wire, Duration::ZERO..=IDLE_MOST)?;
    Ok(Some(idle).filter(|idle| !idle.is_zero()))
}

impl TryFrom<v1::rose::Option> for Setting {
    type Error = Malformed;

    fn try_from(option: v1::rose::Option) -> Result<Self, Malformed> {
        use v1::rose::option::Value as V;
        let timer = |field, t| duration(field, t, TIMER_LEAST..=TIMER_MOST);
        Ok(match option.value.ok_or_else(|| Malformed::absent("value"))? {
            V::T1(t) => Self::T1(timer("t1", t)?),
            V::T2(t) => Self::T2(timer("t2", t)?),
            V::T3(t) => Self::T3(timer("t3", t)?),
            V::Idle(t) => Self::Idle(idle(t)?),
            V::Paclen(n) => Self::Paclen(Bounded::parse("paclen", n)?),
            V::HoldBack(t) => Self::HoldBack(timer("hold_back", t)?),
            V::Stream(on) => Self::Stream(on),
        })
    }
}

impl From<Setting> for v1::rose::Option {
    fn from(setting: Setting) -> Self {
        use v1::rose::option::Value as V;
        let value = match setting {
            Setting::T1(t) => V::T1(span(t)),
            Setting::T2(t) => V::T2(span(t)),
            Setting::T3(t) => V::T3(span(t)),
            Setting::Idle(t) => V::Idle(span(t.unwrap_or_default())),
            Setting::Paclen(n) => V::Paclen(n.get()),
            Setting::HoldBack(t) => V::HoldBack(span(t)),
            Setting::Stream(on) => V::Stream(on),
        };
        Self { value: Some(value) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dial {
    pub destination: Address,
    pub called: Option<station::Id>,
    pub via: Digipeaters,
    pub options: Settings<Setting>,
    pub user_data: UserData,
}

impl TryFrom<v1::rose::Dial> for Dial {
    type Error = Malformed;

    fn try_from(dial: v1::rose::Dial) -> Result<Self, Malformed> {
        Ok(Self {
            destination: required(dial.destination, "destination")?,
            called: optional(dial.called, "called")?,
            via: Digipeaters::parse(dial.via, dial.calling_via)?,
            options: Settings::parse("options", dial.options)?,
            user_data: UserData::parse("user_data", dial.user_data)?,
        })
    }
}

impl From<Dial> for v1::rose::Dial {
    fn from(dial: Dial) -> Self {
        Self {
            destination: Some(dial.destination.into()),
            called: dial.called.map(Into::into),
            via: dial.via.called.wire(),
            options: dial.options.wire(),
            user_data: dial.user_data.into(),
            calling_via: dial.via.calling.wire(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Linked(NeighborLinked),
    Requested(Requested),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requested {
    pub through: NeighborLinked,
    pub lci: Lci,
    pub random_number: Option<u16>,
}

impl TryFrom<v1::rose::Progress> for Progress {
    type Error = Malformed;

    fn try_from(progress: v1::rose::Progress) -> Result<Self, Malformed> {
        use v1::rose::progress::Progress as P;
        match progress.progress.ok_or_else(|| Malformed::absent("progress"))? {
            P::Linked(linked) => Ok(Self::Linked(required(Some(linked), "linked")?)),
            P::Requested(requested) => Ok(Self::Requested(required(Some(requested), "requested")?)),
        }
    }
}

impl From<Progress> for v1::rose::Progress {
    fn from(progress: Progress) -> Self {
        use v1::rose::progress::Progress as P;
        let progress = match progress {
            Progress::Linked(linked) => P::Linked(linked.into()),
            Progress::Requested(requested) => P::Requested(requested.into()),
        };
        Self { progress: Some(progress) }
    }
}

impl TryFrom<v1::rose::Requested> for Requested {
    type Error = Malformed;

    fn try_from(requested: v1::rose::Requested) -> Result<Self, Malformed> {
        Ok(Self {
            through: required(requested.through, "through")?,
            lci: channel("lci", requested.lci)?,
            random_number: random_number(requested.random_number)?,
        })
    }
}

impl From<Requested> for v1::rose::Requested {
    fn from(requested: Requested) -> Self {
        Self {
            through: Some(requested.through.into()),
            lci: u32::from(requested.lci.value()),
            random_number: requested.random_number.map(u32::from),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub remote: Party,
    pub local: Party,
    pub via: Path,
    pub called_via: Path,
    pub through: NeighborLinked,
    pub lci: Lci,
    pub random_number: Option<u16>,
    pub user_data: UserData,
}

impl TryFrom<v1::rose::Caller> for Caller {
    type Error = Malformed;

    fn try_from(caller: v1::rose::Caller) -> Result<Self, Malformed> {
        let (remote, local) = required_pair(caller.remote, caller.local)?;
        Ok(Self {
            remote,
            local,
            via: Path::parse("via", caller.via)?,
            called_via: Path::parse("called_via", caller.called_via)?,
            through: required(caller.through, "through")?,
            lci: channel("lci", caller.lci)?,
            random_number: random_number(caller.random_number)?,
            user_data: UserData::parse("user_data", caller.user_data)?,
        })
    }
}

impl From<Caller> for v1::rose::Caller {
    fn from(caller: Caller) -> Self {
        Self {
            remote: Some(caller.remote.into()),
            local: Some(caller.local.into()),
            via: caller.via.wire(),
            through: Some(caller.through.into()),
            user_data: caller.user_data.into(),
            called_via: caller.called_via.wire(),
            lci: u32::from(caller.lci.value()),
            random_number: caller.random_number.map(u32::from),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Established {
    pub remote: Party,
    pub local: Party,
    pub lci: u32,
    pub largest_packet: u32,
    pub through: NeighborLinked,
}

impl TryFrom<v1::rose::Established> for Established {
    type Error = Malformed;

    fn try_from(established: v1::rose::Established) -> Result<Self, Malformed> {
        let (remote, local) = required_pair(established.remote, established.local)?;
        Ok(Self {
            remote,
            local,
            lci: established.lci,
            largest_packet: established.largest_packet,
            through: required(established.through, "through")?,
        })
    }
}

impl From<Established> for v1::rose::Established {
    fn from(established: Established) -> Self {
        Self {
            remote: Some(established.remote.into()),
            local: Some(established.local.into()),
            lci: established.lci,
            largest_packet: established.largest_packet,
            through: Some(established.through.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cause {
    pub cause: u8,
    pub diagnostic: u8,
}

impl Cause {
    fn parse(cause: u32, diagnostic: u32) -> Result<Self, Malformed> {
        Ok(Self { cause: octet("cause", cause)?, diagnostic: octet("diagnostic", diagnostic)? })
    }
}

impl std::fmt::Display for Cause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cause {} diagnostic {}", self.cause, self.diagnostic)
    }
}

impl TryFrom<v1::rose::Clear> for Cause {
    type Error = Malformed;

    fn try_from(clear: v1::rose::Clear) -> Result<Self, Malformed> {
        Self::parse(clear.cause, clear.diagnostic)
    }
}

impl From<Cause> for v1::rose::Clear {
    fn from(clear: Cause) -> Self {
        Self { cause: u32::from(clear.cause), diagnostic: u32::from(clear.diagnostic) }
    }
}

impl TryFrom<v1::rose::Restarted> for Cause {
    type Error = Malformed;

    fn try_from(reset: v1::rose::Restarted) -> Result<Self, Malformed> {
        Self::parse(reset.cause, reset.diagnostic)
    }
}

impl From<Cause> for v1::rose::Restarted {
    fn from(reset: Cause) -> Self {
        Self { cause: u32::from(reset.cause), diagnostic: u32::from(reset.diagnostic) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleared {
    pub cause: Cause,
    pub local: bool,
    pub failed_at: Option<Station>,
}

impl Cleared {
    pub fn neighbor_out_of_order(&self) -> bool {
        self.local && packet::Cause::from(self.cause.cause) == packet::Cause::OutOfOrder
    }
}

impl std::fmt::Display for Cleared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cleared, {}", self.cause)?;
        if self.neighbor_out_of_order() {
            f.write_str(" (the neighbor is out of order)")?;
        }
        Ok(())
    }
}

impl TryFrom<v1::rose::Cleared> for Cleared {
    type Error = Malformed;

    fn try_from(cleared: v1::rose::Cleared) -> Result<Self, Malformed> {
        Ok(Self {
            cause: Cause::parse(cleared.cause, cleared.diagnostic)?,
            local: cleared.local,
            failed_at: optional(cleared.failed_at, "failed_at")?,
        })
    }
}

impl From<Cleared> for v1::rose::Cleared {
    fn from(cleared: Cleared) -> Self {
        Self {
            cause: u32::from(cleared.cause.cause),
            diagnostic: u32::from(cleared.cause.diagnostic),
            local: cleared.local,
            failed_at: cleared.failed_at.map(Into::into),
        }
    }
}

reasons! {
    Lost = v1::rose::lost::Reason {
        Reassembly = "reassembly failed",
    }
    InterruptRefused = v1::rose::interrupt_refused::Reason {
        NoInterrupts = "nointerrupts",
        NotReady = "not ready",
    }
}
