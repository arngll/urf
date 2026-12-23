// SPDX-License-Identifier: ISC

use std::ffi::CStr;
use std::mem::offset_of;

use libc::{c_int, c_short, c_uchar, c_uint, pollfd};

mod shell;

#[expect(dead_code, reason = "only C programs use it")]
pub const AXMON_HDR_LEN: c_int = 5;
#[expect(dead_code, reason = "only C programs use it")]
pub const AXMON_FRAME_MAX: c_int = 1500;
pub const AXMON_MAX_FD: usize = 3;
const CLOSED: c_int = -1;
pub const AXMON_KERNEL: c_int = 0;
pub const AXMON_MONITOR: c_int = 1;
pub const AXMON_WAMPES: c_int = 2;
pub const AXMON_FRAMED_NONE: c_int = 0;
#[expect(dead_code, reason = "only C programs use it")]
pub const AXMON_FRAMED_SHIM: c_int = 1;
#[expect(dead_code, reason = "only C programs use it")]
pub const AXMON_FRAMED_WAMPES: c_int = 2;
pub const AXMON_MASK_I: c_uchar = 0x01;
pub const AXMON_MASK_UI: c_uchar = 0x02;
#[expect(dead_code, reason = "only C programs use it")]
pub const AXMON_MASK_NONE: c_uchar = 0x00;
pub const AXMON_MASK_ALL: c_uchar = AXMON_MASK_I | AXMON_MASK_UI;
const READY: c_short = libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;

#[repr(C)]
pub struct Monitor {
    fd: [c_int; AXMON_MAX_FD],
    framed: [c_int; AXMON_MAX_FD],
    kind: [c_int; AXMON_MAX_FD],
    mask: c_uchar,
    nfd: c_int,
}

const _: () = {
    assert!(size_of::<Monitor>() == 44);
    assert!(offset_of!(Monitor, fd) == 0);
    assert!(offset_of!(Monitor, framed) == 12);
    assert!(offset_of!(Monitor, kind) == 24);
    assert!(offset_of!(Monitor, mask) == 36);
    assert!(offset_of!(Monitor, nfd) == 40);
};

impl Monitor {
    pub(crate) const EMPTY: Self = Self {
        fd: [CLOSED; AXMON_MAX_FD],
        framed: [AXMON_FRAMED_NONE; AXMON_MAX_FD],
        kind: [AXMON_KERNEL; AXMON_MAX_FD],
        mask: 0,
        nfd: 0,
    };

    pub(crate) fn of_packet_socket(fd: c_int) -> Self {
        Self { fd: [fd, CLOSED, CLOSED], mask: 1, nfd: 1, ..Self::EMPTY }
    }

    pub(crate) fn alive(&self) -> c_int {
        self.sources().iter().filter(|&&fd| fd >= 0).count() as c_int
    }

    pub(crate) fn source_name(&self, index: c_int) -> &'static CStr {
        match self.index(index).map(|index| self.kind[index]) {
            Some(AXMON_KERNEL) => c"AX.25 packet socket",
            Some(AXMON_MONITOR) => c"AX.25 monitor",
            Some(AXMON_WAMPES) => c"WAMPES monitor",
            _ => c"no source",
        }
    }

    pub(crate) fn retire(&mut self, index: c_int) -> Option<c_int> {
        let index = self.index(index)?;
        let fd = std::mem::replace(&mut self.fd[index], CLOSED);
        self.mask &= !(1 << index);
        if fd >= 0 { Some(fd) } else { None }
    }

    pub(crate) fn polled(&self) -> Vec<pollfd> {
        self.sources().iter().map(|&fd| pollfd { fd, events: libc::POLLIN, revents: 0 }).collect()
    }

    fn sources(&self) -> &[c_int] {
        let count = usize::try_from(self.nfd).unwrap_or(0).min(AXMON_MAX_FD);
        &self.fd[..count]
    }

    fn index(&self, index: c_int) -> Option<usize> {
        usize::try_from(index).ok().filter(|&index| index < self.sources().len())
    }
}

pub(crate) fn ready(polled: &[pollfd]) -> c_uint {
    let ready = polled.iter().enumerate().filter(|(_, source)| source.revents & READY != 0);
    ready.map(|(index, _)| 1 << index).sum()
}
