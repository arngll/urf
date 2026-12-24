// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::SocketAddr;

use tokio::time::Instant;

use super::routes::{Routes, Station};
use super::strangers::Strangers;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Address {
    Peer(usize),
    Stranger { socket: usize, at: SocketAddr },
}

#[derive(Debug)]
pub(crate) struct Stations {
    routes: Routes<Address>,
    strangers: BTreeMap<usize, Strangers>,
}

impl Stations {
    pub(crate) fn new(
        peers: impl IntoIterator<Item = (Station, usize)>,
        open_sockets: impl IntoIterator<Item = usize>,
    ) -> Self {
        let peers = peers.into_iter().map(|(station, peer)| (station, Address::Peer(peer)));
        let strangers = open_sockets.into_iter().map(|socket| (socket, Strangers::default()));
        Self { routes: Routes::new(peers), strangers: strangers.collect() }
    }

    pub(crate) fn takes_strangers_on(&self, socket: usize) -> bool {
        self.strangers.contains_key(&socket)
    }

    pub(crate) fn heard(&mut self, frame: &[u8], peer: usize) {
        self.routes.heard(frame, Address::Peer(peer));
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
        let known = strangers.arrived(at, now);
        let Some(frame) = frame else { return };
        let address = Address::Stranger { socket, at };
        if !known {
            if let Some(forgotten) = strangers.add(at, now) {
                self.routes.forget(Address::Stranger { socket, at: forgotten });
            }
            self.routes.add(address);
        }
        self.routes.heard(frame, address);
    }

    pub(crate) fn addresses_for(&mut self, frame: &[u8], now: Instant) -> Vec<Address> {
        self.forget_silent(now);
        self.routes.addresses_for(frame)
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
