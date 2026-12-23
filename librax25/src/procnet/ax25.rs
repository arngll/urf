// SPDX-License-Identifier: ISC

use std::mem::offset_of;
use std::ptr;

use libc::{c_char, c_int, c_long, c_uchar, c_ulong, c_ushort};

use super::{Entry, Fields, Order};
use crate::field::{octets, text};

const DIGIPEATERS: usize = 8;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Link {
    pub(crate) magic: c_ulong,
    pub(crate) dev: [c_char; 14],
    pub(crate) src_addr: [c_char; 10],
    pub(crate) dest_addr: [c_char; 10],
    pub(crate) digi_addr: [[c_char; 11]; DIGIPEATERS],
    pub(crate) ndigi: c_int,
    pub(crate) st: c_uchar,
    pub(crate) vs: c_ushort,
    pub(crate) vr: c_ushort,
    pub(crate) va: c_ushort,
    pub(crate) t1timer: c_ulong,
    pub(crate) t1: c_ulong,
    pub(crate) t2timer: c_ulong,
    pub(crate) t2: c_ulong,
    pub(crate) t3timer: c_ulong,
    pub(crate) t3: c_ulong,
    pub(crate) idletimer: c_ulong,
    pub(crate) idle: c_ulong,
    pub(crate) n2count: c_uchar,
    pub(crate) n2: c_uchar,
    pub(crate) rtt: c_ulong,
    pub(crate) window: c_uchar,
    pub(crate) paclen: c_ushort,
    pub(crate) sndq: c_ushort,
    pub(crate) rcvq: c_ushort,
    pub(crate) inode: c_ulong,
    pub(crate) next: *mut Self,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) call: [c_char; 10],
    pub(crate) dev: [c_char; 14],
    pub(crate) cnt: c_int,
    pub(crate) t: c_long,
    pub(crate) next: *mut Self,
}

const _: () = {
    assert!(size_of::<Link>() == 248);
    assert!(offset_of!(Link, magic) == 0);
    assert!(offset_of!(Link, dev) == 8);
    assert!(offset_of!(Link, src_addr) == 22);
    assert!(offset_of!(Link, dest_addr) == 32);
    assert!(offset_of!(Link, digi_addr) == 42);
    assert!(offset_of!(Link, ndigi) == 132);
    assert!(offset_of!(Link, st) == 136);
    assert!(offset_of!(Link, vs) == 138);
    assert!(offset_of!(Link, vr) == 140);
    assert!(offset_of!(Link, va) == 142);
    assert!(offset_of!(Link, t1timer) == 144);
    assert!(offset_of!(Link, t1) == 152);
    assert!(offset_of!(Link, t2timer) == 160);
    assert!(offset_of!(Link, t2) == 168);
    assert!(offset_of!(Link, t3timer) == 176);
    assert!(offset_of!(Link, t3) == 184);
    assert!(offset_of!(Link, idletimer) == 192);
    assert!(offset_of!(Link, idle) == 200);
    assert!(offset_of!(Link, n2count) == 208);
    assert!(offset_of!(Link, n2) == 209);
    assert!(offset_of!(Link, rtt) == 216);
    assert!(offset_of!(Link, window) == 224);
    assert!(offset_of!(Link, paclen) == 226);
    assert!(offset_of!(Link, sndq) == 228);
    assert!(offset_of!(Link, rcvq) == 230);
    assert!(offset_of!(Link, inode) == 232);
    assert!(offset_of!(Link, next) == 240);

    assert!(size_of::<Route>() == 48);
    assert!(offset_of!(Route, call) == 0);
    assert!(offset_of!(Route, dev) == 10);
    assert!(offset_of!(Route, cnt) == 24);
    assert!(offset_of!(Route, t) == 32);
    assert!(offset_of!(Route, next) == 40);
};

impl Entry for Link {
    const HEADING_LINES: usize = 0;
    const ORDER: Order = Order::Reversed;

    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        let magic = fields.hexadecimal()?;
        let dev = text(fields.word()?);
        let source = fields.word()?;
        let mut path = fields.word()?.split(|&octet| octet == b',');
        let dest_addr = text(path.next()?);
        let mut digi_addr = [[0; 11]; DIGIPEATERS];
        let mut ndigi = 0;
        for (slot, digipeater) in digi_addr.iter_mut().zip(path) {
            *slot = text(digipeater);
            ndigi += 1;
        }
        Some(Self {
            magic,
            dev,
            src_addr: text(source.strip_suffix(b"*").unwrap_or(source)),
            dest_addr,
            digi_addr,
            ndigi,
            st: fields.number()?,
            vs: fields.number()?,
            vr: fields.number()?,
            va: fields.number()?,
            t1timer: fields.number()?,
            t1: fields.number()?,
            t2timer: fields.number()?,
            t2: fields.number()?,
            t3timer: fields.number()?,
            t3: fields.number()?,
            idletimer: fields.number()?,
            idle: fields.number()?,
            n2count: fields.number()?,
            n2: fields.number()?,
            rtt: fields.number()?,
            window: fields.number()?,
            paclen: fields.number()?,
            sndq: fields.number_or_star()?,
            rcvq: fields.number_or_star()?,
            inode: fields.number_or_star()?,
            next: ptr::null_mut(),
        })
    }
}

impl Link {
    pub(crate) fn is_between(&self, source: &[u8], destination: &[u8], device: &[u8]) -> bool {
        octets(&self.src_addr).eq_ignore_ascii_case(source)
            && octets(&self.dest_addr).eq_ignore_ascii_case(destination)
            && octets(&self.dev) == device
    }
}

impl Entry for Route {
    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        Some(Self {
            call: text(fields.word()?),
            dev: text(fields.word()?),
            cnt: 0,
            t: 0,
            next: ptr::null_mut(),
        })
    }
}
