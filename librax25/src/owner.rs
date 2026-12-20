// SPDX-License-Identifier: ISC

use std::mem::{self, offset_of};

use libc::{c_int, sa_family_t, sockaddr_un, socklen_t};
use rax25_wire::Name;

use crate::errno::Errno;
use crate::kernel;

const PATH: usize = offset_of!(sockaddr_un, sun_path);

pub(crate) enum Owner {
    Kernel,
    Ours(Name),
}

pub(crate) fn of(fd: c_int) -> Owner {
    let program = Errno::last();
    let mut address: sockaddr_un = unsafe { mem::zeroed() };
    let mut length = size_of::<sockaddr_un>() as socklen_t;
    let named = unsafe { kernel::getsockname(fd, (&raw mut address).cast(), &raw mut length) };
    program.set();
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
