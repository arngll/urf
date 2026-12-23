// SPDX-License-Identifier: ISC

use std::mem::{self, offset_of};

use libc::{c_int, sa_family_t, sockaddr_un, socklen_t};
use rax25_wire::Name;

use crate::errno::preserving_errno;
use crate::kernel;

#[cfg(test)]
mod tests;

const PATH: usize = offset_of!(sockaddr_un, sun_path);

pub(crate) enum Owner {
    Kernel,
    Ours(Name),
}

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
    if named < 0 || address.sun_family != libc::AF_UNIX as sa_family_t {
        return Owner::Kernel;
    }
    let path = address.sun_path.map(|octet| octet as u8);
    let used = (length as usize).saturating_sub(PATH);
    match path.get(..used) {
        Some([0, name @ ..]) => Name::read(name).map_or(Owner::Kernel, Owner::Ours),
        _ => Owner::Kernel,
    }
}
