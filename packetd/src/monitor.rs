// SPDX-License-Identifier: ISC

//! The monitor: frames passing, and stations heard.
//!
//! Every frame the switch receives or transmits on a port is an
//! event, with its addresses, the bytes as they appeared and the
//! time; a received AX.25 frame is also a station heard.  Whoever
//! asked to watch gets what its filter admits, by port, protocol and
//! station, as `subscribers` gives things: without waiting.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::collections::BTreeSet;

use bytes::Bytes;
use protocol::ax25::Addressed;
use urf::types::station;
use urf_protocol::ax25::{Modulus, Pid};

use crate::listener::Ports;
use crate::port;

/// The protocol a frame belongs to, as the monitor's filter names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Protocol {
    Ax25,
    Netrom,
    Rose,
    Arngll,
}

/// A frame that passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) port: port::Num,
    pub(crate) protocol: Protocol,
    /// The AX.25 addresses, where the frame has them.
    pub(crate) src: Option<station::Id>,
    pub(crate) dst: Option<station::Id>,
    pub(crate) via: Vec<(station::Id, bool)>,
    pub(crate) parsed: Option<protocol::ax25::Frame>,
    pub(crate) raw: Bytes,
    pub(crate) at_unix_ms: i64,
    pub(crate) transmitted: bool,
    pub(crate) modulus: Option<Modulus>,
}

/// A station heard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Heard {
    pub(crate) station: station::Id,
    pub(crate) port: port::Num,
    pub(crate) at_unix_ms: i64,
    pub(crate) via: Vec<(station::Id, bool)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    Frame(Frame),
    Heard(Heard),
}

impl Frame {
    /// An AX.25 frame as it passed on `port`, read for its addresses
    /// and the protocol its PID names.
    pub(crate) fn ax25(
        port: port::Num,
        frame: &Addressed,
        raw: Bytes,
        transmitted: bool,
        modulus: Option<Modulus>,
    ) -> Self {
        let parsed = frame.clone().into_frame(modulus.unwrap_or(Modulus::Mod8)).ok();
        let protocol = match parsed.as_ref().and_then(protocol::ax25::Frame::pid) {
            Some(Pid::NetRom) => Protocol::Netrom,
            Some(Pid::X25Plp) => Protocol::Rose,
            _ => Protocol::Ax25,
        };
        Self {
            port,
            protocol,
            src: Some(*frame.src_id()),
            dst: Some(*frame.dst_id()),
            via: frame.path().hops().collect(),
            parsed,
            raw,
            at_unix_ms: crate::subscribers::now_unix_ms(),
            transmitted,
            modulus,
        }
    }

    pub(crate) fn typed(&self) -> Option<urf::packet::Frame> {
        let parsed = self.parsed.as_ref()?;
        Some(urf::packet::Frame {
            src: self.src?,
            dst: self.dst?,
            via: self.via.iter().map(|&(id, repeated)| urf::packet::Hop { id, repeated }).collect(),
            control: parsed.control(),
            pid: parsed.pid(),
            info: parsed.info().clone(),
        })
    }

    /// An ARNGLL frame as it passed on `port`: no AX.25 addresses.
    pub(crate) fn arngll(port: port::Num, raw: Bytes, transmitted: bool) -> Self {
        Self {
            port,
            protocol: Protocol::Arngll,
            src: None,
            dst: None,
            via: Vec::new(),
            parsed: None,
            raw,
            at_unix_ms: crate::subscribers::now_unix_ms(),
            transmitted,
            modulus: None,
        }
    }
}

/// What a watcher asked to see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Filter {
    pub(crate) heard: bool,
    pub(crate) frames: bool,
    pub(crate) ports: Ports,
    /// Empty admits every protocol.
    pub(crate) protocols: BTreeSet<Protocol>,
    /// Empty admits every station; else one end must be named.
    pub(crate) stations: BTreeSet<station::Id>,
}

impl Filter {
    fn on_port(&self, port: port::Num) -> bool {
        match &self.ports {
            Ports::Every => true,
            Ports::Only(set) => set.contains(&port),
        }
    }
}

impl crate::subscribers::Wants<Event> for Filter {
    fn wants(&self, event: &Event) -> bool {
        match event {
            Event::Frame(f) => {
                self.frames
                    && self.on_port(f.port)
                    && (self.protocols.is_empty() || self.protocols.contains(&f.protocol))
                    && (self.stations.is_empty()
                        || f.src.is_some_and(|s| self.stations.contains(&s))
                        || f.dst.is_some_and(|d| self.stations.contains(&d)))
            }
            Event::Heard(h) => {
                self.heard
                    && self.on_port(h.port)
                    && (self.stations.is_empty() || self.stations.contains(&h.station))
            }
        }
    }
}

/// Everyone watching.
pub(crate) type Subscribers = crate::subscribers::Subscribers<Filter, Event>;
