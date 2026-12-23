// SPDX-License-Identifier: ISC

use libc::c_int;
#[cfg(not(test))]
use libc::c_long;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Descriptor(c_int);

impl Descriptor {
    pub(crate) fn new(fd: c_int) -> Self {
        Self(fd)
    }
}

#[cfg(not(test))]
impl Descriptor {
    pub(crate) fn raw(&self) -> c_int {
        self.0
    }

    pub(crate) fn into_raw(self) -> c_int {
        self.0
    }

    pub(crate) fn close(self) {
        // SAFETY: `close` takes no pointer. `self` owns the descriptor, since
        // `new` is given only descriptors that were just made for us or sent to
        // us, and both `close` and `into_raw` consume the `Descriptor`.
        unsafe { libc::syscall(libc::SYS_close, c_long::from(self.0)) };
    }
}
