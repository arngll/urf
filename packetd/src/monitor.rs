// SPDX-License-Identifier: ISC

//! The monitor: frames passing, and stations heard.
//!
//! Every frame the switch receives or transmits on a port is an
//! event, with its addresses, the bytes as they appeared and the
//! time.  Whoever asked to watch gets what its filter admits, as
//! `subscribers` gives things: without waiting.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use bytes::Bytes;
use protocol::arngll::{FrameInfo, FrameType};
use protocol::ax25::Addressed;
use protocol::{ClassifyError, LinkFrame};
use urf::types::arngll::Address;
use urf::types::ax25::{Frame as Ax25Frame, Hop};
use urf::wire::arngll;
use urf::wire::monitor::{
    ArngllFilter, Ax25Filter, Direction, Frame as Decoded, Heard, How, Kind, Observed, Seen,
    Station, Watched,
};
use urf_protocol::ax25::{ControlField, Modulus, UnnumberedKind};

use crate::listener::Ports;
use crate::port;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Passed {
    pub(crate) on: port::Num,
    pub(crate) raw: Bytes,
    pub(crate) observed: Observed,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    Frame(Passed),
    Heard(port::Num, Heard),
}

fn ax25(frame: &Addressed, modulus: Option<Modulus>) -> Option<Seen> {
    let parsed = frame.clone().into_frame(modulus.unwrap_or(Modulus::Mod8)).ok()?;
    let control = parsed.control();
    let numbered = !matches!(control, ControlField::U { .. });
    let frame = Ax25Frame {
        src: *frame.src_id(),
        dst: *frame.dst_id(),
        via: path(frame),
        control,
        pid: parsed.pid(),
        info: parsed.info().clone(),
    };
    Some(Seen { frame, modulus_known: numbered && modulus.is_some() })
}

fn path(frame: &Addressed) -> Vec<Hop> {
    frame.path().hops().map(|(id, repeated)| Hop { id, repeated }).collect()
}

pub(crate) fn relayed(info: &FrameInfo) -> Option<arngll::Relayed> {
    let (relay, direction) = info.relay()?;
    let direction = match direction {
        protocol::arngll::Direction::Inbound => arngll::Direction::TowardRelay,
        protocol::arngll::Direction::Outbound => arngll::Direction::FromRelay,
    };
    Some(arngll::Relayed { relay: Address::of(relay)?, direction: Some(direction) })
}

fn data(info: &FrameInfo, payload: &[u8]) -> Option<arngll::Frame> {
    if info.frame_type() != FrameType::Data {
        return None;
    }
    Some(arngll::Frame {
        source: Address::of(info.src())?,
        destination: arngll::Destination::of(info.dst())?,
        relayed: relayed(info),
        acknowledgment_requested: info.ack_requested(),
        payload: Bytes::copy_from_slice(payload),
    })
}

pub(crate) fn decoded(
    frame: &Result<LinkFrame, ClassifyError>,
    modulus: Option<Modulus>,
    raw: &Bytes,
) -> Decoded {
    let known = match frame {
        Ok(LinkFrame::Ax25(frame)) => ax25(frame, modulus).map(Decoded::Ax25),
        Ok(LinkFrame::Arngll(info, payload)) => data(info, payload).map(Decoded::Arngll),
        Err(_) => None,
    };
    known.unwrap_or_else(|| Decoded::Undecodable(raw.clone()))
}

fn relay_heard(info: &FrameInfo) -> Option<Address> {
    let relayed = relayed(info)?;
    (relayed.direction == Some(arngll::Direction::FromRelay)).then_some(relayed.relay)
}

pub(crate) fn stations_heard(
    frame: &LinkFrame,
    port: &port::Name,
    at: jiff::Timestamp,
) -> Vec<Heard> {
    let (stations, via): (Vec<Station>, _) = match frame {
        LinkFrame::Ax25(frame) => {
            let via = path(frame);
            let repeaters = via.iter().filter(|hop| hop.repeated).map(|hop| hop.id);
            let ids = std::iter::once(*frame.src_id()).chain(repeaters);
            (ids.map(Station::Ax25).collect(), via)
        }
        LinkFrame::Arngll(info, _) => {
            let addresses = Address::of(info.src()).into_iter().chain(relay_heard(info));
            (addresses.map(Station::Arngll).collect(), Vec::new())
        }
    };
    let heard = |station| Heard { port: port.clone(), at, station, via: via.clone() };
    stations.into_iter().map(heard).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Filter {
    pub(crate) watched: Watched,
    pub(crate) ports: Ports,
    pub(crate) directions: Vec<Direction>,
    pub(crate) ax25: Option<Ax25Filter>,
    pub(crate) arngll: Option<ArngllFilter>,
}

fn kind(control: ControlField) -> Kind {
    match control {
        ControlField::I { .. } => Kind::Information,
        ControlField::S { .. } => Kind::Supervisory,
        ControlField::U { kind: UnnumberedKind::Ui, .. } => Kind::Ui,
        ControlField::U { .. } => Kind::OtherUnnumbered,
    }
}

fn any_of<T>(alternatives: &[T], admits: impl Fn(&T) -> bool) -> bool {
    alternatives.is_empty() || alternatives.iter().any(admits)
}

fn admits_ax25(filter: &Ax25Filter, frame: &Ax25Frame) -> bool {
    any_of(&filter.sources, |source| source.matches(&frame.src))
        && any_of(&filter.destinations, |destination| destination.matches(&frame.dst))
        && any_of(&filter.pids, |&pid| frame.pid.map(u8::from) == Some(pid))
        && any_of(&filter.kinds, |&wanted| wanted == kind(frame.control))
}

fn admits_arngll(filter: &ArngllFilter, frame: &arngll::Frame) -> bool {
    any_of(&filter.sources, |&source| source == frame.source)
        && any_of(&filter.destinations, |&destination| destination == frame.destination)
}

impl Filter {
    pub(crate) fn every_frame() -> Self {
        Self {
            watched: Watched::Frames,
            ports: Ports::Every,
            directions: Vec::new(),
            ax25: None,
            arngll: None,
        }
    }

    fn admits(&self, frame: &Decoded) -> bool {
        if self.ax25.is_none() && self.arngll.is_none() {
            return true;
        }
        match frame {
            Decoded::Ax25(seen) => {
                self.ax25.as_ref().is_some_and(|filter| admits_ax25(filter, &seen.frame))
            }
            Decoded::Arngll(frame) => {
                self.arngll.as_ref().is_some_and(|filter| admits_arngll(filter, frame))
            }
            Decoded::Undecodable(_) => false,
        }
    }
}

fn direction(how: &How) -> Direction {
    match how {
        How::Received(_) => Direction::Received,
        How::Transmitted(_) => Direction::Transmitted,
    }
}

impl crate::subscribers::Wants<Event> for Filter {
    fn wants(&self, event: &Event) -> bool {
        match event {
            Event::Frame(passed) => {
                self.watched != Watched::Heard
                    && self.ports.answer_on(passed.on)
                    && any_of(&self.directions, |&wanted| wanted == direction(&passed.observed.how))
                    && self.admits(&passed.observed.frame)
            }
            Event::Heard(on, _) => self.watched != Watched::Frames && self.ports.answer_on(*on),
        }
    }
}

/// Everyone watching.
pub(crate) type Subscribers = crate::subscribers::Subscribers<Filter, Event>;

#[cfg(test)]
mod tests;
