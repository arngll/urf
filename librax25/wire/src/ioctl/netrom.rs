// SPDX-License-Identifier: ISC

use libc::{IFNAMSIZ, c_char, c_int, c_uint};

use super::ax25::{self, MAX_DIGIS};
use super::{NOTHING, SIOCPROTOPRIVATE, Shape, copied_in};

pub const SIOCNRDECOBS: u64 = SIOCPROTOPRIVATE + 2;

#[repr(C)]
pub struct Route {
    pub kind: c_int,
    pub callsign: ax25::Address,
    pub device: [c_char; IFNAMSIZ],
    pub quality: c_uint,
    pub mnemonic: [c_char; 7],
    pub neighbor: ax25::Address,
    pub obs_count: c_uint,
    pub ndigis: c_uint,
    pub digipeaters: [ax25::Address; MAX_DIGIS],
}

pub(super) fn shape(request: u64) -> Option<Shape> {
    match request {
        libc::SIOCADDRT | libc::SIOCDELRT => Some(copied_in::<Route>()),
        SIOCNRDECOBS => Some(NOTHING),
        _ => None,
    }
}
