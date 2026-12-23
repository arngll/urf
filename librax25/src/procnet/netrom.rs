// SPDX-License-Identifier: ISC

use std::mem::offset_of;
use std::ptr;

use libc::{c_char, c_int, c_uchar, c_ulong, c_ushort};

use super::{Entry, Fields, Order, Timer};
use crate::field::{octets, text};
use crate::ports::Port;
use crate::ports::netrom::Netrom;

const OWN_QUALITY: c_uchar = 255;
const OWN_OBSOLESCENCE: c_uchar = 6;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Socket {
    pub(crate) user_addr: [c_char; 10],
    pub(crate) dest_node: [c_char; 10],
    pub(crate) src_node: [c_char; 10],
    pub(crate) dev: [c_char; 14],
    pub(crate) my_circuit: [c_char; 6],
    pub(crate) ur_circuit: [c_char; 6],
    pub(crate) st: c_uchar,
    pub(crate) vs: c_ushort,
    pub(crate) vr: c_ushort,
    pub(crate) va: c_ushort,
    pub(crate) t1timer: c_ulong,
    pub(crate) t1: c_ulong,
    pub(crate) t2timer: c_ulong,
    pub(crate) t2: c_ulong,
    pub(crate) t4timer: c_ulong,
    pub(crate) t4: c_ulong,
    pub(crate) idletimer: c_ulong,
    pub(crate) idle: c_ulong,
    pub(crate) n2count: c_uchar,
    pub(crate) n2: c_uchar,
    pub(crate) window: c_uchar,
    pub(crate) sndq: c_ushort,
    pub(crate) rcvq: c_ushort,
    pub(crate) inode: c_ulong,
    pub(crate) next: *mut Self,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub(crate) addr: c_int,
    pub(crate) call: [c_char; 10],
    pub(crate) dev: [c_char; 14],
    pub(crate) qual: c_int,
    pub(crate) lock: c_int,
    pub(crate) cnt: c_int,
    pub(crate) next: *mut Self,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) call: [c_char; 10],
    pub(crate) alias: [c_char; 7],
    pub(crate) w: c_uchar,
    pub(crate) n: c_uchar,
    pub(crate) qual1: c_uchar,
    pub(crate) qual2: c_uchar,
    pub(crate) qual3: c_uchar,
    pub(crate) obs1: c_uchar,
    pub(crate) obs2: c_uchar,
    pub(crate) obs3: c_uchar,
    pub(crate) addr1: c_int,
    pub(crate) addr2: c_int,
    pub(crate) addr3: c_int,
    pub(crate) next: *mut Self,
}

#[derive(Default)]
struct Route {
    quality: c_uchar,
    obsolescence: c_uchar,
    neighbor: c_int,
}

const _: () = {
    assert!(size_of::<Socket>() == 152);
    assert!(offset_of!(Socket, user_addr) == 0);
    assert!(offset_of!(Socket, dest_node) == 10);
    assert!(offset_of!(Socket, src_node) == 20);
    assert!(offset_of!(Socket, dev) == 30);
    assert!(offset_of!(Socket, my_circuit) == 44);
    assert!(offset_of!(Socket, ur_circuit) == 50);
    assert!(offset_of!(Socket, st) == 56);
    assert!(offset_of!(Socket, vs) == 58);
    assert!(offset_of!(Socket, vr) == 60);
    assert!(offset_of!(Socket, va) == 62);
    assert!(offset_of!(Socket, t1timer) == 64);
    assert!(offset_of!(Socket, t1) == 72);
    assert!(offset_of!(Socket, t2timer) == 80);
    assert!(offset_of!(Socket, t2) == 88);
    assert!(offset_of!(Socket, t4timer) == 96);
    assert!(offset_of!(Socket, t4) == 104);
    assert!(offset_of!(Socket, idletimer) == 112);
    assert!(offset_of!(Socket, idle) == 120);
    assert!(offset_of!(Socket, n2count) == 128);
    assert!(offset_of!(Socket, n2) == 129);
    assert!(offset_of!(Socket, window) == 130);
    assert!(offset_of!(Socket, sndq) == 132);
    assert!(offset_of!(Socket, rcvq) == 134);
    assert!(offset_of!(Socket, inode) == 136);
    assert!(offset_of!(Socket, next) == 144);

    assert!(size_of::<Neighbor>() == 48);
    assert!(offset_of!(Neighbor, addr) == 0);
    assert!(offset_of!(Neighbor, call) == 4);
    assert!(offset_of!(Neighbor, dev) == 14);
    assert!(offset_of!(Neighbor, qual) == 28);
    assert!(offset_of!(Neighbor, lock) == 32);
    assert!(offset_of!(Neighbor, cnt) == 36);
    assert!(offset_of!(Neighbor, next) == 40);

    assert!(size_of::<Node>() == 48);
    assert!(offset_of!(Node, call) == 0);
    assert!(offset_of!(Node, alias) == 10);
    assert!(offset_of!(Node, w) == 17);
    assert!(offset_of!(Node, n) == 18);
    assert!(offset_of!(Node, qual1) == 19);
    assert!(offset_of!(Node, qual2) == 20);
    assert!(offset_of!(Node, qual3) == 21);
    assert!(offset_of!(Node, obs1) == 22);
    assert!(offset_of!(Node, obs2) == 23);
    assert!(offset_of!(Node, obs3) == 24);
    assert!(offset_of!(Node, addr1) == 28);
    assert!(offset_of!(Node, addr2) == 32);
    assert!(offset_of!(Node, addr3) == 36);
    assert!(offset_of!(Node, next) == 40);
};

impl Entry for Socket {
    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        let user_addr = text(fields.word()?);
        let dest_node = text(fields.word()?);
        let src_node = text(fields.word()?);
        let dev = text(fields.word()?);
        let my_circuit = text(fields.word()?);
        let ur_circuit = text(fields.word()?);
        let st = fields.number()?;
        let vs = fields.number()?;
        let vr = fields.number()?;
        let va = fields.number()?;
        let t1 = fields.timer()?;
        let t2 = fields.timer()?;
        let t4 = fields.timer()?;
        let idle = fields.timer()?;
        let n2: Timer<c_uchar> = fields.timer()?;
        Some(Self {
            user_addr,
            dest_node,
            src_node,
            dev,
            my_circuit,
            ur_circuit,
            st,
            vs,
            vr,
            va,
            t1timer: t1.now,
            t1: t1.limit,
            t2timer: t2.now,
            t2: t2.limit,
            t4timer: t4.now,
            t4: t4.limit,
            idletimer: idle.now,
            idle: idle.limit,
            n2count: n2.now,
            n2: n2.limit,
            window: fields.number()?,
            sndq: fields.number()?,
            rcvq: fields.number()?,
            inode: fields.number()?,
            next: ptr::null_mut(),
        })
    }
}

impl Entry for Neighbor {
    const ORDER: Order = Order::Reversed;

    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        Some(Self {
            addr: fields.number()?,
            call: text(fields.word()?),
            dev: text(fields.word()?),
            qual: fields.number()?,
            lock: fields.number()?,
            cnt: fields.number()?,
            next: ptr::null_mut(),
        })
    }
}

impl Entry for Node {
    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        let call = text(fields.word()?);
        let alias = text(fields.word()?);
        let w = fields.number()?;
        let n = fields.number()?;
        let first = Route::read(fields).unwrap_or_default();
        let second = Route::read(fields).unwrap_or_default();
        let third = Route::read(fields).unwrap_or_default();
        Some(Self {
            call,
            alias,
            w,
            n,
            qual1: first.quality,
            qual2: second.quality,
            qual3: third.quality,
            obs1: first.obsolescence,
            obs2: second.obsolescence,
            obs3: third.obsolescence,
            addr1: first.neighbor,
            addr2: second.neighbor,
            addr3: third.neighbor,
            next: ptr::null_mut(),
        })
    }
}

impl Route {
    fn read(fields: &mut Fields<'_>) -> Option<Self> {
        Some(Self {
            quality: fields.number()?,
            obsolescence: fields.number()?,
            neighbor: fields.number()?,
        })
    }
}

impl Node {
    pub(crate) fn of_port(port: &Port<Netrom>) -> Self {
        let address = port.entry.address;
        let call = match address.ssid() {
            0 => format!("{address}-0"),
            _ => address.to_string(),
        };
        Self {
            call: text(call.as_bytes()),
            alias: text(port.entry.settings.alias.to_bytes()),
            w: 1,
            n: 0,
            qual1: OWN_QUALITY,
            qual2: 0,
            qual3: 0,
            obs1: OWN_OBSOLESCENCE,
            obs2: 0,
            obs3: 0,
            addr1: 0,
            addr2: 0,
            addr3: 0,
            next: ptr::null_mut(),
        }
    }

    pub(crate) fn is_named(&self, name: &[u8]) -> bool {
        octets(&self.call).eq_ignore_ascii_case(name)
            || octets(&self.alias).eq_ignore_ascii_case(name)
    }
}
