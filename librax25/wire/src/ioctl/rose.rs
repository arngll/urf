// SPDX-License-Identifier: ISC

use libc::{IFNAMSIZ, c_char, c_uchar, c_uint, c_ushort};

use super::ax25;
use super::{NOTHING, SIOCPROTOPRIVATE, Shape, copied_in, copied_out};

const SIOCRSGCAUSE: u64 = SIOCPROTOPRIVATE;
const SIOCRSSCAUSE: u64 = SIOCPROTOPRIVATE + 1;
const SIOCRSSL2CALL: u64 = SIOCPROTOPRIVATE + 2;
const SIOCRSACCEPT: u64 = SIOCPROTOPRIVATE + 3;
const SIOCRSCLRRT: u64 = SIOCPROTOPRIVATE + 4;
const SIOCRSGL2CALL: u64 = SIOCPROTOPRIVATE + 5;
const SIOCRSGFACILITIES: u64 = SIOCPROTOPRIVATE + 6;

const MAX_DIGIS: usize = 6;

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

#[repr(C)]
struct Facilities {
    source_address: Address,
    dest_address: Address,
    source_call: ax25::Address,
    dest_call: ax25::Address,
    source_ndigis: c_uchar,
    dest_ndigis: c_uchar,
    source_digipeaters: [ax25::Address; MAX_DIGIS],
    dest_digipeaters: [ax25::Address; MAX_DIGIS],
    random_number: c_uint,
    fail_address: Address,
    fail_call: ax25::Address,
}

pub(super) fn shape(request: u64) -> Option<Shape> {
    match request {
        libc::SIOCADDRT | libc::SIOCDELRT => Some(copied_in::<Route>()),
        SIOCRSGCAUSE => Some(copied_out::<Cause>()),
        SIOCRSSCAUSE => Some(copied_in::<Cause>()),
        SIOCRSSL2CALL => Some(copied_in::<ax25::Address>()),
        SIOCRSGL2CALL => Some(copied_out::<ax25::Address>()),
        SIOCRSGFACILITIES => Some(copied_out::<Facilities>()),
        SIOCRSACCEPT | SIOCRSCLRRT => Some(NOTHING),
        _ => None,
    }
}
