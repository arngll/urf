// SPDX-License-Identifier: ISC

use bytes::Bytes;
use packet_api::v1::ErrorReason;
use tokio::sync::watch;
use urf::netrom;
use urf::netrom::wire::{ClientFamily, DATAGRAM_MOST, Families};
use urf::packet::calls::{Bind, Netrom};
use urf::packet::{Arrival, Endpoint, Handle};
use urf::station;

const IPV4: u8 = 4;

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
    TooLong,
    NoRoute,
    Unsent,
}

pub(crate) struct Side {
    handle: Handle,
    node: station::Id,
    endpoint: Endpoint<Netrom>,
    bound: watch::Receiver<bool>,
}

fn ipv4(packet: &[u8]) -> bool {
    packet.first().is_some_and(|first| first >> 4 == IPV4)
}

impl Side {
    pub(crate) async fn bind(
        handle: Handle,
        node: station::Id,
    ) -> Result<Self, urf::packet::Error> {
        let families = Families::new([ClientFamily::IP]).expect("one family");
        let name = netrom::wire::Name::Datagrams { node, families };
        let endpoint =
            handle.bind::<Netrom>(Bind { name, backlog: None, answer_time: None }).await?;
        let bound = endpoint.bound();
        Ok(Self { handle, node, endpoint, bound })
    }

    pub(crate) async fn send(&self, to: station::Id, packet: Bytes) -> Result<(), Refused> {
        if !ipv4(&packet) {
            return Err(Refused::NotIpv4);
        }
        if packet.len() > DATAGRAM_MOST {
            return Err(Refused::TooLong);
        }
        let datagram = netrom::wire::Send {
            source: self.node,
            destination: to,
            family: ClientFamily::IP,
            info: packet,
        };
        self.handle.send_datagram(datagram).await.map_err(|why| match why.reason() {
            Some(ErrorReason::RouteNotFound) => Refused::NoRoute,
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
    if ipv4(&datagram.info) {
        Heard::Packet { from: datagram.source, packet: datagram.info }
    } else {
        Heard::Unreadable
    }
}

#[cfg(test)]
mod tests;
