// SPDX-License-Identifier: ISC

use std::mem::offset_of;

use libc::{c_char, c_uint, time_t};

use crate::ax25::Address;

pub const MHEARD_TYPE_SABM: c_uint = 0;
pub const MHEARD_TYPE_SABME: c_uint = 1;
pub const MHEARD_TYPE_DISC: c_uint = 2;
pub const MHEARD_TYPE_UA: c_uint = 3;
pub const MHEARD_TYPE_DM: c_uint = 4;
pub const MHEARD_TYPE_RR: c_uint = 5;
pub const MHEARD_TYPE_RNR: c_uint = 6;
pub const MHEARD_TYPE_REJ: c_uint = 7;
pub const MHEARD_TYPE_FRMR: c_uint = 8;
pub const MHEARD_TYPE_I: c_uint = 9;
pub const MHEARD_TYPE_UI: c_uint = 10;
pub const MHEARD_TYPE_UNKNOWN: c_uint = 11;

pub const MHEARD_MODE_TEXT: c_uint = 0x0001;
pub const MHEARD_MODE_ARP: c_uint = 0x0002;
pub const MHEARD_MODE_IP_DG: c_uint = 0x0004;
pub const MHEARD_MODE_IP_VC: c_uint = 0x0008;
pub const MHEARD_MODE_NETROM: c_uint = 0x0010;
pub const MHEARD_MODE_ROSE: c_uint = 0x0020;
pub const MHEARD_MODE_FLEXNET: c_uint = 0x0040;
pub const MHEARD_MODE_TEXNET: c_uint = 0x0080;
pub const MHEARD_MODE_PSATPB: c_uint = 0x0100;
pub const MHEARD_MODE_PSATFT: c_uint = 0x0200;
pub const MHEARD_MODE_SEGMENT: c_uint = 0x4000;
pub const MHEARD_MODE_UNKNOWN: c_uint = 0x8000;

#[repr(C)]
pub struct Heard {
    pub from_call: Address,
    pub to_call: Address,
    pub portname: [c_char; 20],
    pub count: c_uint,
    pub sframes: c_uint,
    pub uframes: c_uint,
    pub iframes: c_uint,
    pub ndigis: c_uint,
    pub digis: [Address; 8],
    pub first_heard: time_t,
    pub last_heard: time_t,
    pub r#type: c_uint,
    pub mode: c_uint,
    pub spare: [c_char; 128],
}

const _: () = {
    assert!(size_of::<Heard>() == 264);
    assert!(offset_of!(Heard, from_call) == 0);
    assert!(offset_of!(Heard, to_call) == 7);
    assert!(offset_of!(Heard, portname) == 14);
    assert!(offset_of!(Heard, count) == 36);
    assert!(offset_of!(Heard, sframes) == 40);
    assert!(offset_of!(Heard, uframes) == 44);
    assert!(offset_of!(Heard, iframes) == 48);
    assert!(offset_of!(Heard, ndigis) == 52);
    assert!(offset_of!(Heard, digis) == 56);
    assert!(offset_of!(Heard, first_heard) == 112);
    assert!(offset_of!(Heard, last_heard) == 120);
    assert!(offset_of!(Heard, r#type) == 128);
    assert!(offset_of!(Heard, mode) == 132);
    assert!(offset_of!(Heard, spare) == 136);
};
