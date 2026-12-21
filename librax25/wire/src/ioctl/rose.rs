// SPDX-License-Identifier: ISC

use libc::{IFNAMSIZ, c_char, c_uchar, c_ushort};

use super::ax25;
use super::{NOTHING, SIOCPROTOPRIVATE, Shape, copied_in, copied_out};

const SIOCRSGCAUSE: u64 = SIOCPROTOPRIVATE;
const SIOCRSSCAUSE: u64 = SIOCPROTOPRIVATE + 1;
const SIOCRSSL2CALL: u64 = SIOCPROTOPRIVATE + 2;
const SIOCRSACCEPT: u64 = SIOCPROTOPRIVATE + 3;
const SIOCRSCLRRT: u64 = SIOCPROTOPRIVATE + 4;
const SIOCRSGL2CALL: u64 = SIOCPROTOPRIVATE + 5;

#[repr(C)]
struct Address {
    addr: [c_char; 5],
}

#[repr(C)]
struct Route {
    address: Address,
    mask: c_ushort,
    neighbor: ax25::Address,
    device: [c_char; IFNAMSIZ],
    ndigis: c_uchar,
    digipeaters: [ax25::Address; ax25::MAX_DIGIS],
}

#[repr(C)]
struct Cause {
    cause: c_uchar,
    diagnostic: c_uchar,
}

pub(super) fn shape(request: u64) -> Option<Shape> {
    match request {
        libc::SIOCADDRT | libc::SIOCDELRT => Some(copied_in::<Route>()),
        SIOCRSGCAUSE => Some(copied_out::<Cause>()),
        SIOCRSSCAUSE => Some(copied_in::<Cause>()),
        SIOCRSSL2CALL => Some(copied_in::<ax25::Address>()),
        SIOCRSGL2CALL => Some(copied_out::<ax25::Address>()),
        SIOCRSACCEPT | SIOCRSCLRRT => Some(NOTHING),
        _ => None,
    }
}
