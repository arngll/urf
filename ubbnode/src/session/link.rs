// SPDX-License-Identifier: ISC

use tokio::sync::watch;

use urf::monitor::layer3::Layer3;
use urf::monitor::wire::{Frame, Observed};
use urf::session::{Info, Link};
use urf::station;

pub(crate) struct Call {
    nodes: Option<[station::Id; 2]>,
    link: watch::Receiver<Link>,
}

impl Call {
    pub(crate) fn new(info: &Info, link: watch::Receiver<Link>) -> Self {
        Self { nodes: info.nodes(), link }
    }

    pub(super) fn carries(&self, seen: &Observed) -> bool {
        let Frame::Ax25(heard) = &seen.frame else {
            return false;
        };
        let frame = &heard.frame;
        let link = self.link.borrow();
        let on_its_link =
            seen.port == link.port && are_between([link.local, link.remote], frame.src, frame.dst);
        let between_its_nodes = match (self.nodes, frame.layer3()) {
            (Some(nodes), Some(Layer3::Netrom(carried))) => {
                let network = &carried.network;
                are_between(nodes, network.origin().id(), network.destination().id())
            }
            _ => false,
        };
        on_its_link || between_its_nodes
    }
}

fn are_between(ends: [station::Id; 2], src: station::Id, dst: station::Id) -> bool {
    ends == [src, dst] || ends == [dst, src]
}
