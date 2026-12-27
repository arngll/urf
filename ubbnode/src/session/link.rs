// SPDX-License-Identifier: ISC

use tokio::sync::watch;

use urf::circuit::Sender;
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

#[derive(Clone)]
pub(crate) struct CallersCircuit {
    sender: Sender,
    resets: watch::Receiver<u64>,
}

impl CallersCircuit {
    pub(crate) fn new(sender: Sender, resets: watch::Receiver<u64>) -> Self {
        Self { sender, resets }
    }

    pub(crate) fn with_resets_seen(&self) -> Self {
        let mut circuit = self.clone();
        circuit.resets.mark_unchanged();
        circuit
    }

    pub(crate) async fn reset(&self) {
        let _ = self.sender.reset().await;
    }

    pub(crate) async fn was_reset(&mut self) {
        if self.resets.changed().await.is_err() {
            std::future::pending().await
        }
    }
}

fn are_between(ends: [station::Id; 2], src: station::Id, dst: station::Id) -> bool {
    ends == [src, dst] || ends == [dst, src]
}
