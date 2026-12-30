// SPDX-License-Identifier: ISC

#[cfg(test)]
mod tests;

use std::fmt;
use std::num::NonZeroU16;
use std::ops::{Deref, RangeInclusive};
use std::time::Duration;

use packet_api::v1;

use crate::packet::calls;
use crate::station::{Callsign, Id};
use crate::{ax25, netrom, port, rose, time};

pub const LARGEST_PACKET: u32 = 32_639;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {why}")]
pub struct Malformed {
    field: String,
    why: String,
}

impl Malformed {
    pub fn new(field: &str, why: impl fmt::Display) -> Self {
        Self { field: field.to_owned(), why: why.to_string() }
    }

    pub fn absent(field: &str) -> Self {
        Self::new(field, "is absent")
    }

    pub fn field(&self) -> &str {
        &self.field
    }

    pub fn why(&self) -> &str {
        &self.why
    }

    #[must_use]
    pub fn within(self, outer: &str) -> Self {
        Self { field: format!("{outer}.{}", self.field), why: self.why }
    }
}

pub fn required<T, M>(message: Option<M>, field: &str) -> Result<T, Malformed>
where
    T: TryFrom<M, Error = Malformed>,
{
    let message = message.ok_or_else(|| Malformed::absent(field))?;
    T::try_from(message).map_err(|e| e.within(field))
}

pub fn required_pair<T, M>(remote: Option<M>, local: Option<M>) -> Result<(T, T), Malformed>
where
    T: TryFrom<M, Error = Malformed>,
{
    Ok((required(remote, "remote")?, required(local, "local")?))
}

pub fn optional<T, M>(message: Option<M>, field: &str) -> Result<Option<T>, Malformed>
where
    T: TryFrom<M, Error = Malformed>,
{
    message.map(|m| T::try_from(m).map_err(|e| e.within(field))).transpose()
}

pub fn each<T, M>(messages: Vec<M>, field: &str) -> Result<Vec<T>, Malformed>
where
    T: TryFrom<M, Error = Malformed>,
{
    messages
        .into_iter()
        .enumerate()
        .map(|(at, m)| T::try_from(m).map_err(|e| e.within(&format!("{field}[{at}]"))))
        .collect()
}

pub(crate) fn known<T, M>(message: Option<M>) -> Option<T>
where
    T: TryFrom<M>,
{
    message.and_then(|m| T::try_from(m).ok())
}

pub(crate) fn options<T: Copy + Ord + std::fmt::Display>(
    field: &str,
    wire: &[i32],
    known: fn(i32) -> Option<T>,
) -> Result<std::collections::BTreeSet<T>, Malformed> {
    let mut options = std::collections::BTreeSet::new();
    for (at, &n) in wire.iter().enumerate() {
        let place = format!("{field}[{at}]");
        let option =
            known(n).ok_or_else(|| Malformed::new(&place, format!("{n} names no option")))?;
        if !options.insert(option) {
            return Err(Malformed::new(&place, format!("{option} is listed twice")));
        }
    }
    Ok(options)
}

pub(crate) fn wires<T, M: From<T>>(values: impl IntoIterator<Item = T>) -> Vec<M> {
    values.into_iter().map(M::from).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bounded<const LEAST: u32, const MOST: u32>(u32);

impl<const LEAST: u32, const MOST: u32> Bounded<LEAST, MOST> {
    pub const fn new(n: u32) -> Option<Self> {
        if n >= LEAST && n <= MOST { Some(Self(n)) } else { None }
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    pub(crate) fn parse(field: &str, n: u32) -> Result<Self, Malformed> {
        Self::new(n).ok_or_else(|| Malformed::new(field, format!("{n} is not {LEAST} to {MOST}")))
    }
}

impl<const LEAST: u32, const MOST: u32> From<Bounded<LEAST, MOST>> for u32 {
    fn from(n: Bounded<LEAST, MOST>) -> Self {
        n.0
    }
}

impl From<Bounded<1, LARGEST_PACKET>> for Bounded<1, 65_535> {
    fn from(n: Bounded<1, LARGEST_PACKET>) -> Self {
        Self(n.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Via<const MOST: usize>(Vec<Id>);

impl<const MOST: usize> Via<MOST> {
    pub const DIRECT: Self = Self(Vec::new());

    pub fn new(hops: Vec<Id>) -> Result<Self, Vec<Id>> {
        if hops.len() <= MOST { Ok(Self(hops)) } else { Err(hops) }
    }

    pub(crate) fn parse(field: &str, hops: Vec<v1::ax25::Address>) -> Result<Self, Malformed> {
        Self::new(each(hops, field)?)
            .map_err(|hops| Malformed::new(field, format!("{} is more than {MOST}", hops.len())))
    }

    pub(crate) fn wire(self) -> Vec<v1::ax25::Address> {
        wires(self.0)
    }

    pub fn into_vec(self) -> Vec<Id> {
        self.0
    }
}

impl<const MOST: usize> Deref for Via<MOST> {
    type Target = [Id];

    fn deref(&self) -> &[Id] {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Packet,
    Stream,
}

impl Kind {
    pub fn of<S: Setting>(settings: &[S]) -> Self {
        if settings.contains(&S::STREAM) { Self::Stream } else { Self::Packet }
    }
}

pub trait Setting: calls::Value {
    type Name: calls::Value + Copy + Eq + Default + Into<i32> + TryFrom<i32>;

    const STREAM: Self;

    fn paclen(octets: NonZeroU16) -> Result<Self, Malformed>;

    fn name(&self) -> Self::Name;

    fn conflict(_settings: &[Self]) -> Option<Conflict> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Conflict(pub(crate) String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings<S>(Vec<S>);

impl<S> Default for Settings<S> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<S: Setting> Settings<S> {
    pub fn stream() -> Self {
        Self(vec![S::STREAM])
    }

    pub fn stream_with_paclen(paclen: Option<NonZeroU16>) -> Result<Self, Malformed> {
        let mut settings = vec![S::STREAM];
        if let Some(paclen) = paclen {
            settings.push(S::paclen(paclen)?);
        }
        Ok(Self(settings))
    }

    pub fn new(settings: Vec<S>) -> Result<Self, Conflict> {
        let twice = settings
            .iter()
            .enumerate()
            .map(|(at, s)| (at, s.name()))
            .find(|(at, name)| settings[..*at].iter().any(|before| before.name() == *name));
        if let Some((_, name)) = twice {
            return Err(Conflict(format!("{name:?} is given twice")));
        }
        match S::conflict(&settings) {
            Some(conflict) => Err(conflict),
            None => Ok(Self(settings)),
        }
    }

    pub(crate) fn parse<M>(field: &str, options: Vec<M>) -> Result<Self, Malformed>
    where
        S: TryFrom<M, Error = Malformed>,
    {
        Self::new(each(options, field)?).map_err(|conflict| Malformed::new(field, conflict))
    }

    pub(crate) fn wire<M: From<S>>(self) -> Vec<M> {
        wires(self.0)
    }
}

impl<S> Deref for Settings<S> {
    type Target = [S];

    fn deref(&self) -> &[S] {
        &self.0
    }
}

impl<S> IntoIterator for Settings<S> {
    type Item = S;
    type IntoIter = std::vec::IntoIter<S>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

pub fn octet(field: &str, n: u32) -> Result<u8, Malformed> {
    u8::try_from(n).map_err(|_| Malformed::new(field, format!("{n} is not 0 to 255")))
}

pub(crate) fn port_name(field: &str, name: &str) -> Result<port::Name, Malformed> {
    name.parse::<port::Name>().map_err(|why| Malformed::new(field, why))
}

pub(crate) fn port_names(field: &str, names: &[String]) -> Result<Vec<port::Name>, Malformed> {
    names.iter().enumerate().map(|(at, name)| port_name(&format!("{field}[{at}]"), name)).collect()
}

pub(crate) fn duration(
    field: &str,
    wire: prost_types::Duration,
    bounds: RangeInclusive<Duration>,
) -> Result<Duration, Malformed> {
    let length = Duration::try_from(wire).map_err(|why| Malformed::new(field, why))?;
    if bounds.contains(&length) {
        return Ok(length);
    }
    let (least, most) = bounds.into_inner();
    Err(Malformed::new(field, format!("{length:?} is not {least:?} to {most:?}")))
}

pub fn span(length: Duration) -> prost_types::Duration {
    prost_types::Duration::try_from(length)
        .unwrap_or(prost_types::Duration { seconds: i64::MAX, nanos: 0 })
}

pub fn length(field: &str, wire: Option<prost_types::Duration>) -> Result<Duration, Malformed> {
    let wire = wire.ok_or_else(|| Malformed::absent(field))?;
    duration(field, wire, Duration::ZERO..=Duration::MAX)
}

pub(crate) fn time_left(
    field: &str,
    left: Option<prost_types::Duration>,
) -> Result<Option<Duration>, Malformed> {
    left.map(|left| length(field, Some(left))).transpose()
}

pub fn moment(
    field: &str,
    at: Option<prost_types::Timestamp>,
) -> Result<jiff::Timestamp, Malformed> {
    time::timestamp(&at.ok_or_else(|| Malformed::absent(field))?)
        .map_err(|why| Malformed::new(field, why))
}

pub fn optional_moment(
    field: &str,
    at: Option<prost_types::Timestamp>,
) -> Result<Option<jiff::Timestamp>, Malformed> {
    at.map(|at| moment(field, Some(at))).transpose()
}

pub fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

pub fn read_count(field: &str, n: u64) -> Result<usize, Malformed> {
    usize::try_from(n).map_err(|why| Malformed::new(field, why))
}

pub fn read_callsign(field: &str, text: &str) -> Result<Callsign, Malformed> {
    text.parse::<Callsign>()
        .map_err(|_| Malformed::new(field, format!("{text:?} is not a callsign")))
}

macro_rules! reasons {
    ($($(#[$meta:meta])* $name:ident = $wire:path { $($reason:ident = $said:literal),+ $(,)? })+) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::EnumIter)]
        pub enum $name {
            $(#[strum(serialize = $said)] $reason,)+
            #[strum(serialize = "not known")]
            Unknown,
        }

        impl From<i32> for $name {
            fn from(reason: i32) -> Self {
                use $wire as W;
                match W::try_from(reason) {
                    $(Ok(W::$reason) => Self::$reason,)+
                    Ok(W::Unspecified) | Err(_) => Self::Unknown,
                }
            }
        }

        impl From<$name> for i32 {
            fn from(reason: $name) -> Self {
                use $wire as W;
                match reason {
                    $($name::$reason => W::$reason.into(),)+
                    $name::Unknown => W::Unspecified.into(),
                }
            }
        }
    )+};
}
pub(crate) use reasons;

macro_rules! reason_messages {
    ($($name:ty = $message:ty),+ $(,)?) => {$(
        impl TryFrom<$message> for $name {
            type Error = Malformed;

            fn try_from(message: $message) -> Result<Self, Malformed> {
                Ok(Self::from(message.reason))
            }
        }

        impl From<$name> for $message {
            fn from(reason: $name) -> Self {
                Self { reason: reason.into() }
            }
        }
    )+};
}

reasons! {
    Local = v1::local::Reason {
        NoRoute = "no route",
        NoRoom = "no room",
        AlreadyLinked = "already linked",
        Abandoned = "abandoned",
        Unanswered = "unanswered",
        EndpointClosed = "endpoint closed",
        Aborted = "aborted",
        Idle = "idle",
        OwnerGone = "owner gone",
        PortDown = "the port or the link beneath it is down",
        Stopping = "stopping",
    }
    OptionRefused = v1::option_refused::Reason {
        OutOfRange = "out of range",
        NotLive = "not live",
    }
    ResetRefused = v1::reset_refused::Reason {
        NoReset = "no reset",
        NotReady = "not ready",
    }
    Found = v1::Found {
        Live = "live",
        Connected = "connected",
        Ended = "ended",
        StaleInstance = "stale instance",
    }
    State = v1::CircuitState {
        Connected = "connected",
        Disconnecting = "disconnecting",
        Closed = "closed",
    }
}

reason_messages! {
    Local = v1::Local,
    OptionRefused = v1::OptionRefused,
    ResetRefused = v1::ResetRefused,
    ax25::wire::NotConnected = v1::ax25::NotConnected,
    ax25::wire::Ended = v1::ax25::Ended,
    ax25::wire::Restarted = v1::ax25::Restarted,
    ax25::wire::Lost = v1::ax25::Lost,
    netrom::wire::NotConnected = v1::netrom::NotConnected,
    netrom::wire::Ended = v1::netrom::Ended,
    netrom::wire::Lost = v1::netrom::Lost,
    rose::wire::Lost = v1::rose::Lost,
    rose::wire::InterruptRefused = v1::rose::InterruptRefused,
}
