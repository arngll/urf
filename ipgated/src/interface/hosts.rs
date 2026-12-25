// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use bytes::Bytes;

use super::{Services, Why};
use crate::ethernet::{self, Bound, Frame, Kind, Station, Tap};
use crate::fib;
use crate::hosts::{self, Action};

pub(super) struct Hosts<S> {
    pub(super) table: hosts::Hosts<S>,
    tap: Option<Tap<S>>,
}

impl<S: Station + Send + Sync> Hosts<S> {
    pub(super) fn new(own: S, hosts: BTreeMap<Ipv4Addr, S>, tap: bool) -> Self {
        let tap = tap.then(|| Tap::new(own, hosts.clone()));
        Self { table: hosts::Hosts::new(hosts), tap }
    }

    pub(super) async fn outbound(
        &mut self,
        shell: &mut impl Services,
        destination: Ipv4Addr,
        ours: &[fib::Address],
        packet: Bytes,
    ) -> Vec<Action<S>> {
        if fib::broadcast(destination, ours) {
            shell.count(Why::NoBroadcast);
            return Vec::new();
        }
        let Some(next_hop) = shell.next_hop(destination).await else {
            shell.count(Why::Unrouted);
            return Vec::new();
        };
        self.table.packet(shell.now(), next_hop, packet)
    }

    pub(super) async fn carried(&mut self, shell: &mut impl Services, from: S, packet: &[u8]) {
        match &mut self.tap {
            Some(tap) => shell.write(&tap.framed_from(from, Kind::Ipv4, packet)).await,
            None => shell.write(packet).await,
        }
    }

    pub(super) async fn framed(
        &mut self,
        shell: &mut impl Services,
        bytes: &[u8],
    ) -> Vec<Action<S>> {
        let Some(frame) = Frame::read(bytes) else {
            shell.count(Why::Unreadable);
            return Vec::new();
        };
        match frame.kind {
            Kind::Arp => {
                self.framed_arp(shell, frame.payload).await;
                Vec::new()
            }
            Kind::Ipv4 => self.framed_ipv4(shell, frame.destination, frame.payload),
            Kind::Ipv6 => {
                shell.count(Why::NotIpv4);
                Vec::new()
            }
        }
    }

    async fn framed_arp(&mut self, shell: &mut impl Services, payload: &[u8]) {
        let Ok(asked) = crate::arp::parse_ethernet(payload) else {
            return shell.count(Why::Unreadable);
        };
        let Some(answer) = self.tap.as_mut().and_then(|tap| tap.answer(&asked)) else {
            return shell.count(Why::Unrouted);
        };
        shell.write(&answer).await;
    }

    fn framed_ipv4(
        &self,
        shell: &mut impl Services,
        destination: ethernet::Address,
        payload: &[u8],
    ) -> Vec<Action<S>> {
        let Some(tap) = &self.tap else { return Vec::new() };
        let Some((via, packet)) = ethernet::ipv4_of(payload) else {
            shell.count(Why::NotIpv4);
            return Vec::new();
        };
        match tap.stations.bound(destination) {
            Bound::Station(to) => return vec![Action::Send { to, via, packet }],
            Bound::Everyone => shell.count(Why::NoBroadcast),
            Bound::Nobody => shell.count(Why::Unrouted),
        }
        Vec::new()
    }
}
