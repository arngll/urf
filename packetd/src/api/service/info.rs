// SPDX-License-Identifier: ISC

use futures_util::future::join_all;
use protocol::ax25::segment::SegmentSession;
use urf::packet::calls::{Ax25, Netrom, Offered, Rose};
use urf::packet::link::Port;
use urf::station::wire::{BroughtUp, Info};

use super::{KEEPALIVE, STREAM_WINDOW, Service};
use crate::api::outbox::QUEUED;
use crate::api::rings::Rings;
use crate::port;
use crate::served::LARGEST_PACKET;

const SOFTWARE: &str = concat!("packetd ", env!("CARGO_PKG_VERSION"));

fn offered<P: Rings>(largest_packet: u32) -> Offered<P> {
    Offered { largest_packet, live_options: P::LIVE.to_vec() }
}

pub(super) fn largest_ax25(carried: impl Iterator<Item = u16>) -> u32 {
    let longest = carried.max().map_or(0, SegmentSession::largest_unit);
    u32::try_from(longest).unwrap_or(u32::MAX).max(LARGEST_PACKET)
}

impl Service {
    pub(super) fn information(&self) -> Info {
        let stack = &self.0.stack;
        let ports = self.0.switch.port_list();
        let macs = ports.iter().filter_map(|port| self.0.switch.mac(port.id));
        let carried: Vec<_> = macs.map(|mac| mac.default_params().max_info_len().get()).collect();
        Info {
            instance: self.0.clients.instance(),
            software: SOFTWARE.to_owned(),
            ax25: Some(offered::<Ax25>(largest_ax25(carried.iter().copied()))),
            netrom: stack.offers_netrom().then(|| offered::<Netrom>(LARGEST_PACKET)),
            rose: stack.offers_rose().then(|| offered::<Rose>(LARGEST_PACKET)),
            arngll: !carried.is_empty(),
            flexnet: stack.offers_flexnet(),
            max_queued: QUEUED.into(),
            stream_window: STREAM_WINDOW,
            keepalive: KEEPALIVE,
            brought_up: BroughtUp {
                serves_clients: self.0.client_socket.is_served(),
                ports_started: self.0.switch.ports_started(),
            },
            disconnect_within: stack.disconnect_within(),
        }
    }

    pub(super) async fn described_ports(&self) -> Vec<Port> {
        let ports = self.0.switch.port_list();
        join_all(ports.iter().map(|port| self.described_port(port.id))).await
    }

    async fn described_port(&self, port: port::Num) -> Port {
        let Some(mac) = self.0.switch.mac(port) else {
            return port::loopback();
        };
        let occupancy = self.0.channels.occupancy(mac.name()).await;
        let (loss, size) = mac.loss_and_starting_size();
        Port { loss, occupancy, effective_packet_size: Some(size), ..mac.described() }
    }
}
