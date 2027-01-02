// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::LinkFrame;
use protocol::arngll::FrameType;
use protocol::ax25::{Lesson, Opening};
use protocol::hops::{Hop, Next};
use protocol::switched::{Onward, Ports};
use urf::arngll::link::Framing;
use urf::ax25::codec::Addressed;
use urf::station;
use urf_protocol::ax25::Modulus;
use urf_protocol::framing::info_in;

use super::spanning::{Spanning, Switch};
use super::{Claim, Handle, LinkKey};
use crate::config::{SpanningTree, SwitchName};
use crate::port::{self, Leaving, Waits};
use crate::sync::Mutex;

#[derive(Clone)]
pub(super) struct Switched(BTreeMap<port::Num, Arc<Mutex<Switch>>>);

impl Switched {
    pub(super) fn joining(
        ports: &BTreeMap<port::Num, Arc<port::Mac>>,
        trees: &BTreeMap<SwitchName, SpanningTree>,
        remembered_for: Duration,
    ) -> Self {
        let mut switched = Self(BTreeMap::new());
        let mut named: BTreeMap<&SwitchName, Vec<port::Num>> = BTreeMap::new();
        for (&num, mac) in ports {
            match mac.switch() {
                Some(name) => named.entry(name).or_default().push(num),
                None => switched.join(ports, vec![num], None, remembered_for),
            }
        }
        for (name, nums) in named {
            let spanning = trees.get(name).map(|&tree| {
                let named = nums.iter().map(|&num| (num, ports[&num].name().clone()));
                Spanning::new(name.clone(), tree, named.collect())
            });
            switched.join(ports, nums, spanning, remembered_for);
        }
        switched
    }

    fn join(
        &mut self,
        ports: &BTreeMap<port::Num, Arc<port::Mac>>,
        nums: Vec<port::Num>,
        spanning: Option<Spanning>,
        remembered_for: Duration,
    ) {
        let acknowledged_within = nums
            .iter()
            .map(|num| ports[num].arngll().retry.through_relay().ack_timeout)
            .max()
            .unwrap_or_default();
        let bound =
            nums.iter().flat_map(|&num| ports[&num].bound().iter().map(move |&at| (at, num)));
        let joining =
            Ports::joining(nums.clone(), acknowledged_within, remembered_for).binding(bound);
        let switch = Arc::new(Mutex::new(Switch::new(joining, spanning)));
        self.0.extend(nums.into_iter().map(|num| (num, Arc::clone(&switch))));
    }

    pub(super) fn of(&self, port: port::Num) -> &Mutex<Switch> {
        &self.0[&port]
    }

    pub(super) fn switches(&self) -> impl Iterator<Item = &Mutex<Switch>> {
        self.0.values().map(Arc::as_ref)
    }
}

impl Handle {
    pub(crate) fn with_switches(
        mut self,
        trees: &BTreeMap<SwitchName, SpanningTree>,
        remembered_for: Duration,
    ) -> Self {
        let switched = Switched::joining(&self.shared.ports, trees, remembered_for);
        Arc::make_mut(&mut self.shared).switched = switched;
        self
    }

    pub(super) fn switch_onward(
        &self,
        (from, mac): (port::Num, &port::Mac),
        frame: &LinkFrame,
        raw: &[u8],
        now: Instant,
    ) -> bool {
        if let LinkFrame::Arngll(info, payload) = frame
            && info.frame_type() != FrameType::Ack
            && !mac.on_our_network(info, payload)
        {
            return false;
        }
        let for_another_station = !self.is_for_this_station((from, mac), frame);
        let mut switch = self.shared.switched.of(from).lock();
        switch.ports.learn(frame, from, now);
        if !for_another_station {
            return false;
        }
        let onward = switch.ports.onward(frame, raw, from, now);
        let waits = switch.waits_when_sent_on(now);
        drop(switch);
        for port in ports_of(onward) {
            self.send_onward(port, frame, raw, waits.clone());
        }
        true
    }

    pub(crate) fn remembered(
        &self,
        port: port::Num,
        station: station::Id,
        now: Instant,
    ) -> Option<Opening> {
        self.shared.switched.of(port).lock().ports.remembered(station, now)
    }

    pub(crate) fn remember(
        &self,
        port: port::Num,
        station: station::Id,
        lesson: Lesson,
        now: Instant,
    ) {
        self.shared.switched.of(port).lock().ports.remember(station, lesson, now);
    }

    fn is_for_this_station(&self, on: (port::Num, &port::Mac), frame: &LinkFrame) -> bool {
        match (frame, frame.next_hop()) {
            (LinkFrame::Ax25(frame), _) => self.takes_ax25(on, frame),
            (LinkFrame::Arngll(..), Next::Station(Hop::Arngll(next))) => {
                self.holds_arngll(on, next.ham_addr())
            }
            (LinkFrame::Arngll(..), _) => false,
        }
    }

    fn takes_ax25(&self, (port, mac): (port::Num, &port::Mac), frame: &Addressed) -> bool {
        let next = frame.path().next_hop();
        let held = mac.answers_as(next)
            || mac.flexnet_node().is_some_and(|node| node.contains(next))
            || self.shared.listeners.holds(next, port);
        let key = LinkKey { port, remote: *frame.src_id(), local: *frame.dst_id() };
        let on_a_link = || frame.path_complete() && self.lookup_link(&key).is_some();
        let claimed = || {
            matches!(
                self.claimed(port, frame),
                Some(Claim::Ends | Claim::Digipeater { .. } | Claim::Flexnet(_))
            )
        };
        let passed =
            || frame.ui().is_some() && mac.digipeat().repeats(true) && mac.passed(frame).is_some();
        held || on_a_link() || claimed() || passed()
    }

    pub(super) fn switched_toward(
        &self,
        (hearing, mac): (port::Num, &port::Mac),
        frame: &Addressed,
        now: Instant,
    ) -> Vec<port::Num> {
        if frame.path_complete() && self.takes_ax25((hearing, mac), frame) {
            return Vec::new();
        }
        let next = Hop::Ax25(frame.path().next_hop());
        let onward = self.shared.switched.of(hearing).lock().ports.leaves_by(next, hearing, now);
        let mut ports = ports_of(onward);
        ports.retain(|&port| port == hearing || self.carries_ax25(port, frame));
        ports
    }

    pub(super) fn waits_when_sent_on(&self, from: port::Num, now: Instant) -> Waits {
        self.shared.switched.of(from).lock().waits_when_sent_on(now)
    }

    pub(super) fn send_ax25_on(
        &self,
        port: port::Num,
        frame: &Addressed,
        octets: Bytes,
        waits: Waits,
    ) {
        let next = frame.path().next_hop();
        if let Some((mac, leaving)) = self.ax25_leaving(port, next, octets, None, None) {
            mac.transmit(Leaving { waits, ..leaving });
        }
    }

    fn send_onward(&self, port: port::Num, frame: &LinkFrame, raw: &[u8], waits: Waits) {
        match frame {
            LinkFrame::Ax25(frame) => {
                if self.carries_ax25(port, frame) {
                    self.send_ax25_on(port, frame, Bytes::copy_from_slice(raw), waits);
                }
            }
            LinkFrame::Arngll(_, payload) => {
                let raw = Bytes::copy_from_slice(raw);
                if self.carries_arngll(port, payload.len())
                    && let Some((mac, leaving)) =
                        self.arngll_leaving(port, raw, None, Framing::Hdlc)
                {
                    mac.transmit(Leaving { waits, ..leaving });
                }
            }
        }
    }

    fn carries_ax25(&self, port: port::Num, frame: &Addressed) -> bool {
        let Some(mac) = self.mac(port) else {
            return false;
        };
        let digipeaters = frame.digipeaters().len();
        let info = frame.ui().map_or_else(
            || info_in(frame.encode().len(), Modulus::Mod128, digipeaters),
            |ui| ui.info().len(),
        );
        let mode = mac.mode_to(Some(frame.path().next_hop()), None);
        carries(mac, info, mac.params_in(mode, digipeaters).max_info_len().get().into())
    }

    fn carries_arngll(&self, port: port::Num, payload: usize) -> bool {
        self.mac(port)
            .is_some_and(|mac| carries(mac, payload, mac.largest_arngll_packet().get().into()))
    }
}

fn ports_of(onward: Onward<port::Num>) -> Vec<port::Num> {
    match onward {
        Onward::Nowhere => Vec::new(),
        Onward::Port(port) => vec![port],
        Onward::Each(ports) => ports,
    }
}

fn carries(mac: &port::Mac, length: usize, largest: usize) -> bool {
    if length > largest {
        crate::metrics::record_frame_dropped("switched_too_long");
        tracing::debug!(port = %mac.name(), length, largest,
            "frame longer than the port carries is not sent on");
        return false;
    }
    true
}

#[cfg(test)]
mod tests;
