// SPDX-License-Identifier: ISC

use std::mem;

use libc::{c_int, sockaddr_un, socklen_t};

use super::Owner;
use crate::errno::preserving_errno;
use crate::kernel;

pub(crate) fn of(fd: c_int) -> Owner {
    // SAFETY: `sockaddr_un` holds only integers, and zero is a valid value for
    // each of them.
    let mut address: sockaddr_un = unsafe { mem::zeroed() };
    let mut length = size_of::<sockaddr_un>() as socklen_t;
    // SAFETY: `address` and `length` are locals that outlive the call, and
    // `length` holds the size of `address`, so the kernel writes no further
    // than its end.
    let named = preserving_errno(|| unsafe {
        kernel::getsockname(fd, (&raw mut address).cast(), &raw mut length)
    });
    if named < 0 { Owner::Kernel } else { Owner::named(&address, length) }
}
