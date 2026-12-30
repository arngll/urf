// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Instant;

use protocol::heard;

use super::broadcast_line::Broadcast;
use super::routes::{NotSent, Routes, Station};

const MOST_STRANGERS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Address {
    Peer(usize),
    Stranger { socket: usize, at: SocketAddr },
}

#[derive(Debug)]
pub(crate) struct Stations {
    routes: Routes<Address>,
    strangers: BTreeMap<usize, heard::Table<SocketAddr, ()>>,
}

impl Stations {
    pub(crate) fn new(
        peers: impl IntoIterator<Item = (Station, usize)>,
        broadcast: Broadcast,
        open_sockets: impl IntoIterator<Item = usize>,
    ) -> Self {
        let peers = peers.into_iter().map(|(station, peer)| (station, Address::Peer(peer)));
        let strangers =
            open_sockets.into_iter().map(|socket| (socket, heard::Table::holding(MOST_STRANGERS)));
        Self { routes: Routes::new(peers, broadcast), strangers: strangers.collect() }
    }

    pub(crate) fn takes_strangers_on(&self, socket: usize) -> bool {
        self.strangers.contains_key(&socket)
    }

    pub(crate) fn has_route(&self, station: Station, peer: usize) -> bool {
        self.routes.has_route(station, Address::Peer(peer))
    }

    pub(crate) fn heard(&mut self, frame: &[u8], peer: usize, now: Instant) {
        self.routes.heard(frame, Address::Peer(peer), now);
    }

    pub(crate) fn heard_stranger(
        &mut self,
        socket: usize,
        at: SocketAddr,
        frame: Option<&[u8]>,
        now: Instant,
    ) {
        self.forget_silent(now);
        let Some(strangers) = self.strangers.get_mut(&socket) else { return };
        if frame.is_none() && strangers.get(&at).is_none() {
            return;
        }
        if let Some(forgotten) = strangers.heard(at, (), now) {
            self.routes.forget(Address::Stranger { socket, at: forgotten });
        }
        let Some(frame) = frame else { return };
        let address = Address::Stranger { socket, at };
        self.routes.add(address);
        self.routes.heard(frame, address, now);
    }

    pub(crate) fn addresses_for(
        &mut self,
        frame: &[u8],
        now: Instant,
    ) -> Result<Vec<Address>, NotSent> {
        self.forget_silent(now);
        self.routes.addresses_for(frame, now)
    }

    fn forget_silent(&mut self, now: Instant) {
        for (&socket, strangers) in &mut self.strangers {
            for at in strangers.forget_silent(now) {
                self.routes.forget(Address::Stranger { socket, at });
            }
        }
    }
}

#[cfg(test)]
#[path = "stations/tests.rs"]
mod tests;
