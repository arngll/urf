// SPDX-License-Identifier: ISC

mod frame;

use bytes::Bytes;
use packet_api::v1;

use crate::arngll;
use crate::arngll::wire as relay;
use crate::monitor::Hop;
use crate::packet::link::{Mode, Reception};
use crate::packet::wire::{
    Malformed, each, known, moment, octet, optional, port_name, port_names, required, wires,
};
use crate::station;
use crate::{port, time};
pub use frame::Seen;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Received,
    Transmitted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Information,
    Supervisory,
    Ui,
    OtherUnnumbered,
}

fn direction(field: &str, direction: i32) -> Result<Direction, Malformed> {
    match v1::Direction::try_from(direction) {
        Ok(v1::Direction::Received) => Ok(Direction::Received),
        Ok(v1::Direction::Transmitted) => Ok(Direction::Transmitted),
        Ok(v1::Direction::Unspecified) => Err(Malformed::absent(field)),
        Err(why) => Err(Malformed::new(field, why)),
    }
}

fn wire_direction(direction: Direction) -> i32 {
    match direction {
        Direction::Received => v1::Direction::Received.into(),
        Direction::Transmitted => v1::Direction::Transmitted.into(),
    }
}

fn kind(field: &str, kind: i32) -> Result<Kind, Malformed> {
    use v1::ax25::FrameKind as K;
    match K::try_from(kind) {
        Ok(K::I) => Ok(Kind::Information),
        Ok(K::S) => Ok(Kind::Supervisory),
        Ok(K::Ui) => Ok(Kind::Ui),
        Ok(K::OtherU) => Ok(Kind::OtherUnnumbered),
        Ok(K::Unspecified) => Err(Malformed::absent(field)),
        Err(why) => Err(Malformed::new(field, why)),
    }
}

fn wire_kind(kind: Kind) -> i32 {
    use v1::ax25::FrameKind as K;
    match kind {
        Kind::Information => K::I.into(),
        Kind::Supervisory => K::S.into(),
        Kind::Ui => K::Ui.into(),
        Kind::OtherUnnumbered => K::OtherU.into(),
    }
}

fn items<T, U>(
    field: &str,
    items: Vec<T>,
    parse: impl Fn(&str, T) -> Result<U, Malformed>,
) -> Result<Vec<U>, Malformed> {
    items.into_iter().enumerate().map(|(at, item)| parse(&format!("{field}[{at}]"), item)).collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ax25Filter {
    pub sources: Vec<station::Pattern>,
    pub destinations: Vec<station::Pattern>,
    pub pids: Vec<u8>,
    pub kinds: Vec<Kind>,
}

impl TryFrom<v1::ax25::FrameFilter> for Ax25Filter {
    type Error = Malformed;

    fn try_from(filter: v1::ax25::FrameFilter) -> Result<Self, Malformed> {
        Ok(Self {
            sources: each(filter.sources, "sources")?,
            destinations: each(filter.destinations, "destinations")?,
            pids: items("pids", filter.pids, octet)?,
            kinds: items("kinds", filter.kinds, kind)?,
        })
    }
}

impl From<Ax25Filter> for v1::ax25::FrameFilter {
    fn from(filter: Ax25Filter) -> Self {
        Self {
            sources: wires(filter.sources),
            destinations: wires(filter.destinations),
            pids: filter.pids.into_iter().map(u32::from).collect(),
            kinds: filter.kinds.into_iter().map(wire_kind).collect(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArngllFilter {
    pub sources: Vec<arngll::Address>,
    pub destinations: Vec<relay::Destination>,
}

impl TryFrom<v1::arngll::FrameFilter> for ArngllFilter {
    type Error = Malformed;

    fn try_from(filter: v1::arngll::FrameFilter) -> Result<Self, Malformed> {
        Ok(Self {
            sources: each(filter.sources, "sources")?,
            destinations: each(filter.destinations, "destinations")?,
        })
    }
}

impl From<ArngllFilter> for v1::arngll::FrameFilter {
    fn from(filter: ArngllFilter) -> Self {
        Self { sources: wires(filter.sources), destinations: wires(filter.destinations) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watched {
    Heard,
    Frames,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub watched: Watched,
    pub ports: Vec<port::Name>,
    pub directions: Vec<Direction>,
    pub ax25: Option<Ax25Filter>,
    pub arngll: Option<ArngllFilter>,
}

impl TryFrom<v1::MonitorRequest> for Watch {
    type Error = Malformed;

    fn try_from(request: v1::MonitorRequest) -> Result<Self, Malformed> {
        let watched = match (request.heard, request.frames) {
            (true, false) => Watched::Heard,
            (false, true) => Watched::Frames,
            (true, true) => Watched::Both,
            (false, false) => {
                return Err(Malformed::new("frames", "neither frames nor stations heard"));
            }
        };
        Ok(Self {
            watched,
            ports: port_names("ports", &request.ports)?,
            directions: items("directions", request.directions, direction)?,
            ax25: optional(request.ax25, "ax25")?,
            arngll: optional(request.arngll, "arngll")?,
        })
    }
}

impl From<Watch> for v1::MonitorRequest {
    fn from(watch: Watch) -> Self {
        Self {
            heard: matches!(watch.watched, Watched::Heard | Watched::Both),
            frames: matches!(watch.watched, Watched::Frames | Watched::Both),
            ports: watch.ports.into_iter().map(String::from).collect(),
            directions: watch.directions.into_iter().map(wire_direction).collect(),
            ax25: watch.ax25.map(Into::into),
            arngll: watch.arngll.map(Into::into),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    Received(Option<Reception>),
    Transmitted(Option<Mode>),
}

impl How {
    pub fn direction(&self) -> Direction {
        match self {
            Self::Received(_) => Direction::Received,
            Self::Transmitted(_) => Direction::Transmitted,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Ax25(Seen),
    Arngll(relay::Frame),
    Undecodable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Observed {
    pub port: port::Name,
    pub at: jiff::Timestamp,
    pub how: How,
    pub octets: Bytes,
    pub frame: Frame,
}

impl TryFrom<v1::Observed> for Observed {
    type Error = Malformed;

    fn try_from(observed: v1::Observed) -> Result<Self, Malformed> {
        use v1::observed::{Direction as D, Frame as F};
        let how = match observed.direction.ok_or_else(|| Malformed::absent("direction"))? {
            D::Received(received) => How::Received(received.reception.map(Into::into)),
            D::Transmitted(sent) => How::Transmitted(known(sent.mode)),
        };
        let frame = match observed.frame.ok_or_else(|| Malformed::absent("frame"))? {
            F::Ax25(frame) => Frame::Ax25(required(Some(frame), "ax25")?),
            F::Arngll(frame) => Frame::Arngll(required(Some(frame), "arngll")?),
            F::Undecodable(v1::Undecodable {}) => Frame::Undecodable,
        };
        Ok(Self {
            port: port_name("port", &observed.port)?,
            at: moment("at", observed.at)?,
            how,
            octets: observed.octets,
            frame,
        })
    }
}

impl From<Observed> for v1::Observed {
    fn from(observed: Observed) -> Self {
        use v1::observed::{Direction as D, Frame as F};
        let direction = match observed.how {
            How::Received(reception) => {
                D::Received(v1::ReceivedFrame { reception: reception.map(Into::into) })
            }
            How::Transmitted(mode) => {
                D::Transmitted(v1::TransmittedFrame { mode: mode.map(Into::into) })
            }
        };
        let frame = match observed.frame {
            Frame::Ax25(frame) => F::Ax25(frame.into()),
            Frame::Arngll(frame) => F::Arngll(frame.into()),
            Frame::Undecodable => F::Undecodable(v1::Undecodable {}),
        };
        Self {
            port: observed.port.into(),
            at: Some(time::wire_timestamp(observed.at)),
            direction: Some(direction),
            octets: observed.octets,
            frame: Some(frame),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Station {
    Ax25(station::Id),
    Arngll(arngll::Address),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub port: port::Name,
    pub at: jiff::Timestamp,
    pub station: Station,
    pub via: Vec<Hop>,
}

impl TryFrom<v1::Heard> for Heard {
    type Error = Malformed;

    fn try_from(heard: v1::Heard) -> Result<Self, Malformed> {
        use v1::heard::Station as S;
        let station = match heard.station.ok_or_else(|| Malformed::absent("station"))? {
            S::Ax25(address) => Station::Ax25(required(Some(address), "ax25")?),
            S::Arngll(address) => Station::Arngll(required(Some(address), "arngll")?),
        };
        Ok(Self {
            port: port_name("port", &heard.port)?,
            at: moment("at", heard.at)?,
            station,
            via: each(heard.via, "via")?,
        })
    }
}

impl From<Heard> for v1::Heard {
    fn from(heard: Heard) -> Self {
        use v1::heard::Station as S;
        let station = match heard.station {
            Station::Ax25(id) => S::Ax25(id.into()),
            Station::Arngll(address) => S::Arngll(address.into()),
        };
        Self {
            port: heard.port.into(),
            at: Some(time::wire_timestamp(heard.at)),
            station: Some(station),
            via: wires(heard.via),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Observed(Box<Observed>),
    Heard(Heard),
    Dropped(u64),
}

impl TryFrom<v1::MonitorEvent> for Event {
    type Error = Malformed;

    fn try_from(event: v1::MonitorEvent) -> Result<Self, Malformed> {
        use v1::monitor_event::Event as E;
        Ok(match event.event.ok_or_else(|| Malformed::absent("event"))? {
            E::Observed(observed) => {
                Self::Observed(Box::new(required(Some(*observed), "observed")?))
            }
            E::Heard(heard) => Self::Heard(required(Some(heard), "heard")?),
            E::Dropped(dropped) => Self::Dropped(dropped.count),
        })
    }
}

impl From<Event> for v1::MonitorEvent {
    fn from(event: Event) -> Self {
        use v1::monitor_event::Event as E;
        let event = match event {
            Event::Observed(observed) => E::Observed(Box::new((*observed).into())),
            Event::Heard(heard) => E::Heard(heard.into()),
            Event::Dropped(count) => E::Dropped(v1::Dropped { count }),
        };
        Self { event: Some(event) }
    }
}
