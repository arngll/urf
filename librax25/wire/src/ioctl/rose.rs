// SPDX-License-Identifier: ISC

use libc::{IFNAMSIZ, c_char, c_uchar, c_uint, c_ushort};

use super::ax25;
use super::{NOTHING, SIOCPROTOPRIVATE, Shape, copied_in, copied_out};

pub const SIOCRSGCAUSE: u64 = SIOCPROTOPRIVATE;
pub const SIOCRSSCAUSE: u64 = SIOCPROTOPRIVATE + 1;
pub const SIOCRSSL2CALL: u64 = SIOCPROTOPRIVATE + 2;
pub const SIOCRSACCEPT: u64 = SIOCPROTOPRIVATE + 3;
pub const SIOCRSCLRRT: u64 = SIOCPROTOPRIVATE + 4;
pub const SIOCRSGL2CALL: u64 = SIOCPROTOPRIVATE + 5;
pub const SIOCRSGFACILITIES: u64 = SIOCPROTOPRIVATE + 6;

pub const MAX_DIGIS: usize = 6;

#[repr(C)]
pub struct Address {
    addr: [c_char; 5],
}

#[repr(C)]
pub struct Route {
    pub address: Address,
    pub mask: c_ushort,
    pub neighbor: ax25::Address,
    pub device: [c_char; IFNAMSIZ],
    pub ndigis: c_uchar,
    pub digipeaters: [ax25::Address; ax25::MAX_DIGIS],
}

#[repr(C)]
struct Cause {
    cause: c_uchar,
    diagnostic: c_uchar,
}

#[repr(C)]
pub struct Facilities {
    pub source_address: Address,
    pub dest_address: Address,
    pub source_call: ax25::Address,
    pub dest_call: ax25::Address,
    pub source_ndigis: c_uchar,
    pub dest_ndigis: c_uchar,
    pub source_digipeaters: [ax25::Address; MAX_DIGIS],
    pub dest_digipeaters: [ax25::Address; MAX_DIGIS],
    pub random_number: c_uint,
    pub fail_address: Address,
    pub fail_call: ax25::Address,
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
