// SPDX-License-Identifier: ISC

use std::mem::offset_of;

use libc::{sa_family_t, sockaddr_un, socklen_t};
use rax25_wire::Name;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

#[cfg(not(test))]
pub(crate) use shell::of;

const PATH: usize = offset_of!(sockaddr_un, sun_path);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Kernel,
    Ours(Name),
}

impl Owner {
    fn named(address: &sockaddr_un, length: socklen_t) -> Self {
        if address.sun_family != libc::AF_UNIX as sa_family_t {
            return Self::Kernel;
        }
        let path = address.sun_path.map(|octet| octet as u8);
        let used = (length as usize).saturating_sub(PATH);
        match path.get(..used) {
            Some([0, name @ ..]) => Name::read(name).map_or(Self::Kernel, Self::Ours),
            _ => Self::Kernel,
        }
    }
}
