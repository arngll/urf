// SPDX-License-Identifier: ISC

use libc::{c_char, c_int, c_long, c_uchar, c_uint, c_ulong, sa_family_t};

use super::{SIOCPROTOPRIVATE, Shape, copied_in, copied_out};

const SIOCAX25GETUID: u64 = SIOCPROTOPRIVATE;
const SIOCAX25ADDUID: u64 = SIOCPROTOPRIVATE + 1;
const SIOCAX25DELUID: u64 = SIOCPROTOPRIVATE + 2;
const SIOCAX25NOUID: u64 = SIOCPROTOPRIVATE + 3;
const SIOCAX25OPTRT: u64 = SIOCPROTOPRIVATE + 7;
const SIOCAX25CTLCON: u64 = SIOCPROTOPRIVATE + 8;
const SIOCAX25GETINFOOLD: u64 = SIOCPROTOPRIVATE + 9;
const SIOCAX25ADDFWD: u64 = SIOCPROTOPRIVATE + 10;
const SIOCAX25DELFWD: u64 = SIOCPROTOPRIVATE + 11;
const SIOCAX25GETINFO: u64 = SIOCPROTOPRIVATE + 13;

pub(super) const MAX_DIGIS: usize = 8;

#[repr(C)]
pub(super) struct Address {
    call: [c_char; 7],
}

#[repr(C)]
struct Sockaddr {
    family: sa_family_t,
    call: Address,
    ndigis: c_int,
}

#[repr(C)]
struct Routes {
    port_addr: Address,
    dest_addr: Address,
    digi_count: c_uchar,
    digi_addr: [Address; MAX_DIGIS],
}

#[repr(C)]
struct RouteOpt {
    port_addr: Address,
    dest_addr: Address,
    cmd: c_int,
    arg: c_int,
}

#[repr(C)]
struct Ctl {
    port_addr: Address,
    source_addr: Address,
    dest_addr: Address,
    cmd: c_uint,
    arg: c_ulong,
    digi_count: c_uchar,
    digi_addr: [Address; MAX_DIGIS],
}

#[repr(C)]
struct InfoDeprecated {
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
