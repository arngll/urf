// SPDX-License-Identifier: ISC

use std::ffi::CStr;
use std::mem::offset_of;

use libc::{c_int, c_short, c_uchar, c_uint, pollfd};

mod shell;

const SOURCES: usize = 3;
const CLOSED: c_int = -1;
pub(crate) const ONE_FRAME_PER_READ: c_int = 0;
const PACKET_SOCKET: c_int = 0;
const AGWPE_MONITOR: c_int = 1;
const WAMPES_MONITOR: c_int = 2;
const READY: c_short = libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;

#[repr(C)]
pub struct Monitor {
    fd: [c_int; SOURCES],
    framed: [c_int; SOURCES],
    kind: [c_int; SOURCES],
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
        fd: [CLOSED; SOURCES],
        framed: [ONE_FRAME_PER_READ; SOURCES],
        kind: [PACKET_SOCKET; SOURCES],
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
            Some(PACKET_SOCKET) => c"AX.25 packet socket",
            Some(AGWPE_MONITOR) => c"AX.25 monitor",
            Some(WAMPES_MONITOR) => c"WAMPES monitor",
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
        let count = usize::try_from(self.nfd).unwrap_or(0).min(SOURCES);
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
