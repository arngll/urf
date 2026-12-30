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

use super::Handle;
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
    pub(super) fn switch_onward(
        &self,
        (from, mac): (port::Num, &port::Mac),
        frame: &LinkFrame,
        raw: &[u8],
        now: Instant,
    ) {
        let Some(switch) = self.shared.switched.0.get(&from) else {
            return;
        };
        let LinkFrame::Arngll(info, payload) = frame else {
            return;
        };
        if info.frame_type() != FrameType::Ack && !mac.on_our_network(info, payload) {
            return;
        }
        let for_this_station = matches!(
            frame.next_hop(),
            Next::Station(Hop::Arngll(next)) if self.holds_arngll((from, mac), next.ham_addr())
        );
        let onward = {
            let mut switch = switch.lock();
            switch.learn(frame, from, now);
            if for_this_station { Onward::Nowhere } else { switch.onward(frame, raw, from, now) }
        };
        let ports = match onward {
            Onward::Nowhere => return,
            Onward::Port(port) => vec![port],
            Onward::Each(ports) => ports,
        };
        let raw = Bytes::copy_from_slice(raw);
        for port in ports {
            self.send_arngll_onward(port, payload.len(), raw.clone());
        }
    }

    fn send_arngll_onward(&self, port: port::Num, payload: usize, raw: Bytes) {
        let Some(mac) = self.mac(port) else {
            return;
        };
        let largest = mac.link(None).largest_frame;
        if payload > largest as usize {
            crate::metrics::record_frame_dropped("switched_too_long");
            tracing::debug!(port = %mac.name(), payload, largest,
                "ARNGLL: frame longer than the port carries is not sent on");
            return;
        }
        self.transmit_arngll(port, raw, None, Framing::Hdlc);
    }
}

#[cfg(test)]
mod tests;
