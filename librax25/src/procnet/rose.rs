// SPDX-License-Identifier: ISC

use std::mem::offset_of;
use std::ptr;

use libc::{c_char, c_int, c_uchar, c_uint, c_ulong, c_ushort};

use super::{Entry, Fields, Timer};
use crate::field::text;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Socket {
    pub(crate) dest_addr: [c_char; 11],
    pub(crate) dest_call: [c_char; 10],
    pub(crate) src_addr: [c_char; 11],
    pub(crate) src_call: [c_char; 10],
    pub(crate) dev: [c_char; 14],
    pub(crate) lci: c_ushort,
    pub(crate) neigh: c_uint,
    pub(crate) st: c_uchar,
    pub(crate) vs: c_ushort,
    pub(crate) vr: c_ushort,
    pub(crate) va: c_ushort,
    pub(crate) t: c_ushort,
    pub(crate) t1: c_ushort,
    pub(crate) t2: c_ushort,
    pub(crate) t3: c_ushort,
    pub(crate) hb: c_ushort,
    pub(crate) sndq: c_ulong,
    pub(crate) rcvq: c_ulong,
    pub(crate) next: *mut Self,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub(crate) addr: c_int,
    pub(crate) call: [c_char; 10],
    pub(crate) dev: [c_char; 14],
    pub(crate) count: c_uint,
    pub(crate) use_: c_uint,
    pub(crate) mode: [c_char; 4],
    pub(crate) restart: [c_char; 4],
    pub(crate) t0: c_ushort,
    pub(crate) tf: c_ushort,
    pub(crate) next: *mut Self,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) address: [c_char; 11],
    pub(crate) mask: c_uchar,
    pub(crate) n: c_uchar,
    pub(crate) neigh1: c_uint,
    pub(crate) neigh2: c_uint,
    pub(crate) neigh3: c_uint,
    pub(crate) next: *mut Self,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Switched {
    pub(crate) lci1: c_ushort,
    pub(crate) address1: [c_char; 11],
    pub(crate) call1: [c_char; 10],
    pub(crate) neigh1: c_uint,
    pub(crate) lci2: c_ushort,
    pub(crate) address2: [c_char; 11],
    pub(crate) call2: [c_char; 10],
    pub(crate) neigh2: c_uint,
    pub(crate) next: *mut Self,
}

const _: () = {
    assert!(size_of::<Socket>() == 112);
    assert!(offset_of!(Socket, dest_addr) == 0);
    assert!(offset_of!(Socket, dest_call) == 11);
    assert!(offset_of!(Socket, src_addr) == 21);
    assert!(offset_of!(Socket, src_call) == 32);
    assert!(offset_of!(Socket, dev) == 42);
    assert!(offset_of!(Socket, lci) == 56);
    assert!(offset_of!(Socket, neigh) == 60);
    assert!(offset_of!(Socket, st) == 64);
    assert!(offset_of!(Socket, vs) == 66);
    assert!(offset_of!(Socket, vr) == 68);
    assert!(offset_of!(Socket, va) == 70);
    assert!(offset_of!(Socket, t) == 72);
    assert!(offset_of!(Socket, t1) == 74);
    assert!(offset_of!(Socket, t2) == 76);
    assert!(offset_of!(Socket, t3) == 78);
    assert!(offset_of!(Socket, hb) == 80);
    assert!(offset_of!(Socket, sndq) == 88);
    assert!(offset_of!(Socket, rcvq) == 96);
    assert!(offset_of!(Socket, next) == 104);

    assert!(size_of::<Neighbor>() == 56);
    assert!(offset_of!(Neighbor, addr) == 0);
    assert!(offset_of!(Neighbor, call) == 4);
    assert!(offset_of!(Neighbor, dev) == 14);
    assert!(offset_of!(Neighbor, count) == 28);
    assert!(offset_of!(Neighbor, use_) == 32);
    assert!(offset_of!(Neighbor, mode) == 36);
    assert!(offset_of!(Neighbor, restart) == 40);
    assert!(offset_of!(Neighbor, t0) == 44);
    assert!(offset_of!(Neighbor, tf) == 46);
    assert!(offset_of!(Neighbor, next) == 48);

    assert!(size_of::<Node>() == 40);
    assert!(offset_of!(Node, address) == 0);
    assert!(offset_of!(Node, mask) == 11);
    assert!(offset_of!(Node, n) == 12);
    assert!(offset_of!(Node, neigh1) == 16);
    assert!(offset_of!(Node, neigh2) == 20);
    assert!(offset_of!(Node, neigh3) == 24);
    assert!(offset_of!(Node, next) == 32);

    assert!(size_of::<Switched>() == 64);
    assert!(offset_of!(Switched, lci1) == 0);
    assert!(offset_of!(Switched, address1) == 2);
    assert!(offset_of!(Switched, call1) == 13);
    assert!(offset_of!(Switched, neigh1) == 24);
    assert!(offset_of!(Switched, lci2) == 28);
    assert!(offset_of!(Switched, address2) == 30);
    assert!(offset_of!(Switched, call2) == 41);
    assert!(offset_of!(Switched, neigh2) == 52);
    assert!(offset_of!(Switched, next) == 56);
};

impl Entry for Socket {
    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        let dest_addr = text(fields.word()?);
        let dest_call = text(fields.word()?);
        let src_addr = text(fields.word()?);
        let src_call = text(fields.word()?);
        let dev = text(fields.word()?);
        let lci = fields.hexadecimal()?;
        let neigh = fields.number()?;
        let st = fields.number()?;
        let vs = fields.number()?;
        let vr = fields.number()?;
        let va = fields.number()?;
        let t = fields.number()?;
        let t1 = fields.number()?;
        let t2 = fields.number()?;
        let t3 = fields.number()?;
        let hb = fields.number()?;
        let _idle: Timer<c_ulong> = fields.timer()?;
        Some(Self {
            dest_addr,
            dest_call,
            src_addr,
            src_call,
            dev,
            lci,
            neigh,
            st,
            vs,
            vr,
            va,
            t,
            t1,
            t2,
            t3,
            hb,
            sndq: fields.number()?,
            rcvq: fields.number()?,
            next: ptr::null_mut(),
        })
    }
}

impl Entry for Neighbor {
    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        Some(Self {
            addr: fields.number()?,
            call: text(fields.word()?),
            dev: text(fields.word()?),
            count: fields.number()?,
            use_: fields.number()?,
            mode: text(fields.word()?),
            restart: text(fields.word()?),
            t0: fields.number()?,
            tf: fields.number()?,
            next: ptr::null_mut(),
        })
    }
}

impl Entry for Node {
    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        Some(Self {
            address: text(fields.word()?),
            mask: fields.number()?,
            n: fields.number()?,
            neigh1: fields.number().unwrap_or_default(),
            neigh2: fields.number().unwrap_or_default(),
            neigh3: fields.number().unwrap_or_default(),
            next: ptr::null_mut(),
        })
    }
}

impl Entry for Switched {
    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        Some(Self {
            lci1: fields.hexadecimal()?,
            address1: text(fields.word()?),
            call1: text(fields.word()?),
            neigh1: fields.number()?,
            lci2: fields.hexadecimal()?,
            address2: text(fields.word()?),
            call2: text(fields.word()?),
            neigh2: fields.number()?,
            next: ptr::null_mut(),
        })
    }
}
