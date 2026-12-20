// SPDX-License-Identifier: ISC

use libc::{IFNAMSIZ, c_char, c_uchar, c_uint, c_ushort};

use super::ax25;
use super::{NOTHING, SIOCPROTOPRIVATE, Shape, gives, takes};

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
    source_addr: Address,
    dest_addr: Address,
    source_call: ax25::Address,
    dest_call: ax25::Address,
    source_ndigis: c_uchar,
    dest_ndigis: c_uchar,
    source_digis: [ax25::Address; MAX_DIGIS],
    dest_digis: [ax25::Address; MAX_DIGIS],
    rand: c_uint,
    fail_addr: Address,
    fail_call: ax25::Address,
}

pub(super) fn shape(request: u64) -> Option<Shape> {
    match request {
        libc::SIOCADDRT | libc::SIOCDELRT => Some(takes::<Route>()),
        SIOCRSGCAUSE => Some(gives::<Cause>()),
        SIOCRSSCAUSE => Some(takes::<Cause>()),
        SIOCRSSL2CALL => Some(takes::<ax25::Address>()),
        SIOCRSGL2CALL => Some(gives::<ax25::Address>()),
        SIOCRSACCEPT | SIOCRSCLRRT => Some(NOTHING),
        SIOCRSGFACILITIES => Some(gives::<Facilities>()),
        _ => None,
    }
}
