// SPDX-License-Identifier: ISC

use libc::{c_char, c_int, c_long, c_uchar, c_uint, c_ulong, sa_family_t};

use super::{SIOCPROTOPRIVATE, Shape, copied_in, copied_out};

pub const SIOCAX25GETUID: u64 = SIOCPROTOPRIVATE;
pub const SIOCAX25ADDUID: u64 = SIOCPROTOPRIVATE + 1;
pub const SIOCAX25DELUID: u64 = SIOCPROTOPRIVATE + 2;
pub const SIOCAX25NOUID: u64 = SIOCPROTOPRIVATE + 3;
pub const SIOCAX25OPTRT: u64 = SIOCPROTOPRIVATE + 7;
pub const SIOCAX25CTLCON: u64 = SIOCPROTOPRIVATE + 8;
pub const SIOCAX25GETINFOOLD: u64 = SIOCPROTOPRIVATE + 9;
const SIOCAX25ADDFWD: u64 = SIOCPROTOPRIVATE + 10;
const SIOCAX25DELFWD: u64 = SIOCPROTOPRIVATE + 11;
pub const SIOCAX25GETINFO: u64 = SIOCPROTOPRIVATE + 13;

pub const MAX_DIGIS: usize = 8;

#[repr(C)]
pub struct Address {
    call: [c_char; 7],
}

#[repr(C)]
pub struct Sockaddr {
    pub family: sa_family_t,
    pub call: Address,
    pub ndigis: c_int,
}

#[repr(C)]
pub struct Routes {
    pub port_addr: Address,
    pub dest_addr: Address,
    pub digi_count: c_uchar,
    pub digi_addr: [Address; MAX_DIGIS],
}

#[repr(C)]
pub struct RouteOpt {
    pub port_addr: Address,
    pub dest_addr: Address,
    pub cmd: c_int,
    pub arg: c_int,
}

#[repr(C)]
pub struct Ctl {
    pub port_addr: Address,
    pub source_addr: Address,
    pub dest_addr: Address,
    pub cmd: c_uint,
    pub arg: c_ulong,
    pub digi_count: c_uchar,
    pub digi_addr: [Address; MAX_DIGIS],
}

#[repr(C)]
pub struct InfoDeprecated {
    n2: c_uint,
    n2count: c_uint,
    t1: c_uint,
    t1timer: c_uint,
    t2: c_uint,
    t2timer: c_uint,
    t3: c_uint,
    t3timer: c_uint,
    idle: c_uint,
    idletimer: c_uint,
    state: c_uint,
    rcv_q: c_uint,
    snd_q: c_uint,
}

#[repr(C)]
struct Info {
    n2: c_uint,
    n2count: c_uint,
    t1: c_uint,
    t1timer: c_uint,
    t2: c_uint,
    t2timer: c_uint,
    t3: c_uint,
    t3timer: c_uint,
    idle: c_uint,
    idletimer: c_uint,
    state: c_uint,
    rcv_q: c_uint,
    snd_q: c_uint,
    vs: c_uint,
    vr: c_uint,
    va: c_uint,
    vs_max: c_uint,
    paclen: c_uint,
    window: c_uint,
}

#[repr(C)]
struct Fwd {
    port_from: Address,
    port_to: Address,
}

pub(super) fn shape(request: u64) -> Option<Shape> {
    match request {
        SIOCAX25GETINFO => Some(copied_out::<Info>()),
        SIOCAX25GETINFOOLD => Some(copied_out::<InfoDeprecated>()),
        SIOCAX25GETUID | SIOCAX25ADDUID | SIOCAX25DELUID => Some(copied_in::<Sockaddr>()),
        SIOCAX25NOUID => Some(copied_in::<c_long>()),
        SIOCAX25OPTRT => Some(copied_in::<RouteOpt>()),
        SIOCAX25CTLCON => Some(copied_in::<Ctl>()),
        SIOCAX25ADDFWD | SIOCAX25DELFWD => Some(copied_in::<Fwd>()),
        libc::SIOCADDRT | libc::SIOCDELRT => Some(copied_in::<Routes>()),
        _ => None,
    }
}
