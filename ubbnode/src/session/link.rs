// SPDX-License-Identifier: ISC

use urf::monitor::wire::{Frame, Observed};
use urf::session::Link;

pub(super) fn carries(link: &Link, seen: &Observed) -> bool {
    let Frame::Ax25(heard) = &seen.frame else {
        return false;
    };
    let src = heard.frame.src;
    let dst = heard.frame.dst;
    let sent = src == link.local && dst == link.remote;
    let received = src == link.remote && dst == link.local;
    seen.port == link.port && (sent || received)
}
