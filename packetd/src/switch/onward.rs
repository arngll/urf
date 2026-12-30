// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use protocol::LinkFrame;
use protocol::arngll::FrameType;
use protocol::hops::{Hop, Next};
use protocol::switched::{Onward, Ports};
use urf::arngll::link::Framing;
use urf::ax25::codec::Addressed;
use urf_protocol::ax25::Modulus;
use urf_protocol::framing::info_in;

use super::{Claim, Handle, LinkKey};
use crate::config::SwitchName;
use crate::port;
use crate::sync::Mutex;

#[derive(Clone)]
pub(super) struct Switched(BTreeMap<port::Num, Arc<Mutex<Ports<port::Num>>>>);

impl From<&BTreeMap<port::Num, Arc<port::Mac>>> for Switched {
    fn from(ports: &BTreeMap<port::Num, Arc<port::Mac>>) -> Self {
        let mut joined: BTreeMap<&SwitchName, Vec<port::Num>> = BTreeMap::new();
        for (&num, mac) in ports {
            if let Some(name) = mac.switch() {
                joined.entry(name).or_default().push(num);
            }
        }
        let switched = joined.into_values().flat_map(|nums| {
            let acknowledged_within = nums
                .iter()
                .map(|num| ports[num].arngll().retry.through_relay().ack_timeout)
                .max()
                .unwrap_or_default();
            let switch = Arc::new(Mutex::new(Ports::joining(nums.clone(), acknowledged_within)));
            nums.into_iter().map(move |num| (num, Arc::clone(&switch)))
        });
        Self(switched.collect())
    }
}

impl Handle {
    pub(super) fn is_switched(&self, port: port::Num) -> bool {
        self.shared.switched.0.contains_key(&port)
    }

    pub(super) fn switch_onward(
        &self,
        (from, mac): (port::Num, &port::Mac),
        frame: &LinkFrame,
        raw: &[u8],
        now: Instant,
    ) -> bool {
        let Some(switch) = self.shared.switched.0.get(&from) else {
            return false;
        };
        if let LinkFrame::Arngll(info, payload) = frame
            && info.frame_type() != FrameType::Ack
            && !mac.on_our_network(info, payload)
        {
            return false;
        }
        let for_another_station = !self.is_for_this_station((from, mac), frame);
        let onward = {
            let mut switch = switch.lock();
            switch.learn(frame, from, now);
            if for_another_station { switch.onward(frame, raw, from, now) } else { Onward::Nowhere }
        };
        for port in ports_of(onward) {
            self.send_onward(port, frame, raw);
        }
        for_another_station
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
    ) -> Option<Vec<port::Num>> {
        let switch = self.shared.switched.0.get(&hearing)?;
        if frame.path_complete() && self.takes_ax25((hearing, mac), frame) {
            return Some(Vec::new());
        }
        let onward = switch.lock().leaves_by(Hop::Ax25(frame.path().next_hop()), hearing, now);
        let mut ports = ports_of(onward);
        ports.retain(|&port| port == hearing || self.carries_ax25(port, frame));
        Some(ports)
    }

    fn send_onward(&self, port: port::Num, frame: &LinkFrame, raw: &[u8]) {
        match frame {
            LinkFrame::Ax25(frame) => {
                if self.carries_ax25(port, frame) {
                    self.transmit_on_port(port, Bytes::copy_from_slice(raw), None);
                }
            }
            LinkFrame::Arngll(_, payload) => {
                if self.carries_arngll(port, payload.len()) {
                    self.transmit_arngll(port, Bytes::copy_from_slice(raw), None, Framing::Hdlc);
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
            .is_some_and(|mac| carries(mac, payload, mac.link(None).largest_frame as usize))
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
