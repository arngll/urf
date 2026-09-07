// SPDX-License-Identifier: MIT

//! Datagrams heard on the air, and who wants them.
//!
//! A UI frame or an ARNGLL message belongs to no link and no circuit:
//! it is delivered to whoever asked to receive such things, filtered
//! by protocol and port, and it is never waited on.  A subscriber
//! that has fallen behind loses the datagram, as a receiver that is
//! not listening loses a frame on the air, and the loss is counted.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md)

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use bytes::Bytes;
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
    },
    Arngll {
        src: HamAddr,
        dst: HamAddr,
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

impl Filter {
    fn wants(&self, datagram: &Datagram) -> bool {
        (self.protocols.is_empty() || self.protocols.contains(&datagram.addressing.protocol()))
            && match &self.ports {
                Ports::Every => true,
                Ports::Only(set) => set.contains(&datagram.port),
            }
    }
}

/// How many datagrams a subscriber may fall behind by before it
/// loses one.
const QUEUE: usize = 64;

/// Everyone who asked to receive datagrams.
///
/// Shared by the switch's threads, which publish, and the session
/// server, which subscribes; read on every datagram and written only
/// as subscribers come and go.
#[derive(Clone, Default)]
pub(crate) struct Subscribers(Arc<RwLock<Vec<Subscriber>>>);

/// One subscriber: what it asked for, and where to put it.
struct Subscriber {
    filter: Filter,
    tx: tokio::sync::mpsc::Sender<Datagram>,
}

impl Subscribers {
    /// Receive what `filter` admits, until the receiver is dropped.
    pub(crate) fn subscribe(&self, filter: Filter) -> tokio::sync::mpsc::Receiver<Datagram> {
        let (tx, rx) = tokio::sync::mpsc::channel(QUEUE);
        let mut table = self.0.write().unwrap_or_else(|e| e.into_inner());
        table.push(Subscriber { filter, tx });
        rx
    }

    /// Hand `datagram` to every subscriber that wants it, waiting on
    /// none.  Subscribers that have gone are forgotten here.
    pub(crate) fn publish(&self, datagram: &Datagram) {
        let mut table = self.0.write().unwrap_or_else(|e| e.into_inner());
        table.retain(|Subscriber { filter, tx }| {
            if tx.is_closed() {
                return false;
            }
            if filter.wants(datagram) && tx.try_send(datagram.clone()).is_err() {
                crate::metrics::record_frame_dropped("subscriber_behind");
            }
            true
        });
    }
}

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
        subscribers.publish(&ui(port::num(1)));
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
        subscribers.publish(&ui(port::num(1)));
        assert!(subscribers.0.read().unwrap().is_empty());
    }
}
