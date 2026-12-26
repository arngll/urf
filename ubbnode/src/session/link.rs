// SPDX-License-Identifier: ISC

use urf::monitor::layer3::Layer3;
use urf::monitor::wire::{Frame, Observed};
use urf::session::Info;
use urf::station;

pub(super) fn carries(call: &Info, seen: &Observed) -> bool {
    let Frame::Ax25(heard) = &seen.frame else {
        return false;
    };
    let frame = &heard.frame;
    let link = &call.link;
    let on_its_link =
        seen.port == link.port && are_between([link.local, link.remote], frame.src, frame.dst);
    let between_its_nodes = match (call.nodes(), frame.layer3()) {
        (Some(nodes), Some(Layer3::Netrom(carried))) => {
            let network = &carried.network;
            are_between(nodes, network.origin().id(), network.destination().id())
        }
        _ => false,
    };
    on_its_link || between_its_nodes
}

fn are_between(ends: [station::Id; 2], src: station::Id, dst: station::Id) -> bool {
    ends == [src, dst] || ends == [dst, src]
}
