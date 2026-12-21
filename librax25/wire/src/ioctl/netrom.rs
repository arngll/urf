// SPDX-License-Identifier: ISC

use libc::{IFNAMSIZ, c_char, c_int, c_uint};

use super::ax25::{self, MAX_DIGIS};
use super::{NOTHING, SIOCPROTOPRIVATE, Shape, copied_in};

const SIOCNRDECOBS: u64 = SIOCPROTOPRIVATE + 2;

#[repr(C)]
struct Route {
    kind: c_int,
    callsign: ax25::Address,
    device: [c_char; IFNAMSIZ],
    quality: c_uint,
    mnemonic: [c_char; 7],
    neighbor: ax25::Address,
    obs_count: c_uint,
    ndigis: c_uint,
    digipeaters: [ax25::Address; MAX_DIGIS],
}

pub(super) fn shape(request: u64) -> Option<Shape> {
    match request {
        libc::SIOCADDRT | libc::SIOCDELRT => Some(copied_in::<Route>()),
        SIOCNRDECOBS => Some(NOTHING),
        _ => None,
    }
}
