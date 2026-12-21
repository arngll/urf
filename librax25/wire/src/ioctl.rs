// SPDX-License-Identifier: ISC

use libc::{c_int, ifreq, timeval};

use crate::Family;

mod ax25;
mod netrom;
mod rose;

const TIOCOUTQ: u64 = 0x5411;
pub const TIOCINQ: u64 = 0x541b;
const SIOCGSTAMP: u64 = 0x8906;
const SIOCPROTOPRIVATE: u64 = 0x89e0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub takes: usize,
    pub gives: usize,
}

pub const INTERFACE: Shape = both::<ifreq>();

const NOTHING: Shape = Shape { takes: 0, gives: 0 };

const fn takes<T>() -> Shape {
    Shape { takes: size_of::<T>(), gives: 0 }
}

const fn gives<T>() -> Shape {
    Shape { takes: 0, gives: size_of::<T>() }
}

const fn both<T>() -> Shape {
    Shape { takes: size_of::<T>(), gives: size_of::<T>() }
}

pub fn shape(family: Option<Family>, request: u64) -> Option<Shape> {
    interface(request).or_else(|| family.and_then(|family| socket(family, request)))
}

fn interface(request: u64) -> Option<Shape> {
    match request {
        libc::SIOCGIFHWADDR
        | libc::SIOCGIFFLAGS
        | libc::SIOCGIFINDEX
        | libc::SIOCGIFNAME
        | libc::SIOCGIFMTU => Some(INTERFACE),
        _ if changes_interface(request) => Some(INTERFACE),
        _ => None,
    }
}

pub fn changes_interface(request: u64) -> bool {
    matches!(
        request,
        libc::SIOCSIFADDR | libc::SIOCSIFHWADDR | libc::SIOCSIFMTU | libc::SIOCSIFFLAGS
    )
}

fn socket(family: Family, request: u64) -> Option<Shape> {
    match (family, request) {
        (Family::Packet, _) => None,
        (_, TIOCOUTQ | TIOCINQ) => Some(gives::<c_int>()),
        (_, SIOCGSTAMP) => Some(gives::<timeval>()),
        (Family::Ax25, _) => ax25::shape(request),
        (Family::Netrom, _) => netrom::shape(request),
        (Family::Rose, _) => rose::shape(request),
    }
}
