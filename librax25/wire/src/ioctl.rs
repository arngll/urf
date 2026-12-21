// SPDX-License-Identifier: ISC

use libc::ifreq;

use crate::Family;

mod ax25;
mod netrom;
mod rose;

pub const TIOCOUTQ: u64 = 0x5411;
pub const TIOCINQ: u64 = 0x541b;
const SIOCPROTOPRIVATE: u64 = 0x89e0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub copied_in: usize,
    pub copied_out: usize,
}

pub const INTERFACE: Shape = copied_in_and_out::<ifreq>();

const NOTHING: Shape = Shape { copied_in: 0, copied_out: 0 };

const fn copied_in<T>() -> Shape {
    Shape { copied_in: size_of::<T>(), copied_out: 0 }
}

const fn copied_out<T>() -> Shape {
    Shape { copied_in: 0, copied_out: size_of::<T>() }
}

const fn copied_in_and_out<T>() -> Shape {
    Shape { copied_in: size_of::<T>(), copied_out: size_of::<T>() }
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
        (Family::Ax25, _) => ax25::shape(request),
        (Family::Netrom, _) => netrom::shape(request),
        (Family::Rose, _) => rose::shape(request),
    }
}
