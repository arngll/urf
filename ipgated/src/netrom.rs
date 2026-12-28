// SPDX-License-Identifier: ISC

use bytes::Bytes;
use packet_api::v1::ErrorReason;
use tokio::sync::watch;
use urf::netrom;
use urf::netrom::wire::{ClientFamily, DATAGRAM_MOST, Families};
use urf::packet::calls::{Bind, Netrom};
use urf::packet::{Arrival, Endpoint, Error, Handle};
use urf::station;

use crate::ip::is_ipv4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard {
    Packet { from: station::Id, packet: Bytes },
    Unreadable,
    Lost(u64),
    Bound(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    NotIpv4,
    TooLong { largest: usize },
    NoRoute,
    Unsent,
}

pub(crate) struct Side {
    handle: Handle,
    node: station::Id,
    endpoint: Endpoint<Netrom>,
    bound: watch::Receiver<bool>,
}

impl Side {
    pub(crate) async fn bind(handle: Handle, node: station::Id) -> Result<Self, Error> {
        let families = Families::new([ClientFamily::IP]).expect("one family");
        let name = netrom::wire::Name::Datagrams { node, families };
        let endpoint =
            handle.bind::<Netrom>(Bind { name, backlog: None, answer_time: None }).await?;
        let bound = endpoint.bound();
        Ok(Self { handle, node, endpoint, bound })
    }

    pub(crate) async fn send(&self, to: station::Id, packet: Bytes) -> Result<(), Refused> {
        if !is_ipv4(&packet) {
            return Err(Refused::NotIpv4);
        }
        if packet.len() > DATAGRAM_MOST {
            return Err(Refused::TooLong { largest: DATAGRAM_MOST });
        }
        let datagram = netrom::wire::Send {
            source: self.node,
            destination: to,
            family: ClientFamily::IP,
            info: packet,
        };
        self.handle.send_datagram(datagram).await.map_err(|why| match why {
            Error::TooLong { largest, .. } => Refused::TooLong { largest },
            why if why.reason() == Some(ErrorReason::RouteNotFound) => Refused::NoRoute,
            _ => Refused::Unsent,
        })
    }

    pub(crate) async fn next(&mut self) -> Option<Heard> {
        loop {
            let arrival = tokio::select! {
                arrival = self.endpoint.next() => arrival?,
                changed = self.bound.changed() => {
                    changed.ok()?;
                    return Some(Heard::Bound(*self.bound.borrow()));
                }
            };
            match arrival {
                Arrival::Packet(datagram) => return Some(read(datagram)),
                Arrival::Dropped(packets) => return Some(Heard::Lost(packets)),
                _ => {}
            }
        }
    }
}

fn read(datagram: netrom::wire::Received) -> Heard {
    if is_ipv4(&datagram.info) {
        Heard::Packet { from: datagram.source, packet: datagram.info }
    } else {
        Heard::Unreadable
    }
}

#[cfg(test)]
mod tests;
