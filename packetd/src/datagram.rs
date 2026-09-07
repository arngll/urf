// SPDX-License-Identifier: MIT

//! Datagrams heard on the air, and who wants them.
//!
//! A UI frame or an ARNGLL message belongs to no link and no circuit:
//! it is delivered to whoever asked to receive such things, filtered
//! by protocol and port, as `subscribers` gives things: without
//! waiting.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md)

use std::collections::BTreeSet;

use bytes::Bytes;
use protocol::arngll::Direction;
use protocol::ax25::Pid;
use protocol::hamaddr::HamAddr;
use protocol::station;

use crate::listener::Ports;
use crate::port;

/// How a datagram is addressed, which is also which protocol it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Addressing {
    Ax25 {
        src: station::Id,
        dst: station::Id,
        via: Vec<station::Id>,
        /// The protocol identifier: what the payload is.
        pid: Pid,
    },
    Arngll {
        src: HamAddr,
        dst: HamAddr,
        /// The relay station the frame goes through, and which way
        /// it was going when heard: `Outbound` once the relay has
        /// sent it on.
        relay: Option<(HamAddr, Direction)>,
    },
}

/// A datagram, as heard or as sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Datagram {
    pub(crate) port: port::Id,
    pub(crate) addressing: Addressing,
    pub(crate) payload: Bytes,
    pub(crate) at_unix_ms: i64,
}

/// The protocols a subscriber may ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Protocol {
    Ax25Ui,
    Arngll,
}

impl Addressing {
    fn protocol(&self) -> Protocol {
        match self {
            Self::Ax25 { .. } => Protocol::Ax25Ui,
            Self::Arngll { .. } => Protocol::Arngll,
        }
    }
}

/// What a subscriber asked to receive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Filter {
    /// Empty receives every protocol.
    pub(crate) protocols: BTreeSet<Protocol>,
    pub(crate) ports: Ports,
}

impl crate::subscribers::Wants<Datagram> for Filter {
    fn wants(&self, datagram: &Datagram) -> bool {
        (self.protocols.is_empty() || self.protocols.contains(&datagram.addressing.protocol()))
            && match &self.ports {
                Ports::Every => true,
                Ports::Only(set) => set.contains(&datagram.port),
            }
    }
}

/// Everyone who asked to receive datagrams.
pub(crate) type Subscribers = crate::subscribers::Subscribers<Filter, Datagram>;

#[cfg(test)]
mod tests {
    use super::*;

    fn id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    fn ui(port: port::Id) -> Datagram {
        Datagram {
            port,
            addressing: Addressing::Ax25 {
                src: id("N7LEM"),
                dst: id("APRS"),
                via: vec![id("WIDE1-1")],
                pid: Pid::NoLayer3,
            },
            payload: Bytes::from_static(b"hi"),
            at_unix_ms: 0,
        }
    }

    #[test]
    fn a_subscriber_hears_what_its_filter_admits_and_nothing_else() {
        let subscribers = Subscribers::default();
        let mut everything = subscribers.subscribe(Filter {
            protocols: BTreeSet::new(),
            ports: Ports::Every,
        });
        let mut arngll_only = subscribers.subscribe(Filter {
            protocols: [Protocol::Arngll].into_iter().collect(),
            ports: Ports::Every,
        });
        let mut port_two = subscribers.subscribe(Filter {
            protocols: BTreeSet::new(),
            ports: Ports::named([port::num(2)]),
        });
        subscribers.publish(&ui(port::num(1)), "test");
        assert_eq!(everything.try_recv().ok(), Some(ui(port::num(1))));
        assert!(arngll_only.try_recv().is_err(), "a UI frame is not ARNGLL");
        assert!(port_two.try_recv().is_err(), "port 1 is not port 2");
    }

    #[test]
    fn a_subscriber_that_went_away_is_forgotten() {
        let subscribers = Subscribers::default();
        let gone = subscribers.subscribe(Filter {
            protocols: BTreeSet::new(),
            ports: Ports::Every,
        });
        drop(gone);
        subscribers.publish(&ui(port::num(1)), "test");
        assert!(!subscribers.any());
    }
}
