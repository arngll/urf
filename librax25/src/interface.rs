// SPDX-License-Identifier: ISC

use std::ffi::CString;

use libc::{IFNAMSIZ, c_char};

use crate::errno::Errno;
use crate::field::text;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

#[cfg(not(test))]
pub(crate) use shell::up;

fn names(listing: &[u8]) -> impl Iterator<Item = CString> + '_ {
    listing.split(|&octet| octet == b'\n').filter_map(|line| {
        let colon = line.iter().rposition(|&octet| octet == b':')?;
        CString::new(line[..colon].trim_ascii()).ok()
    })
}

fn name_field(name: &[u8]) -> Result<[c_char; IFNAMSIZ], Errno> {
    if name.len() >= IFNAMSIZ { Err(Errno(libc::ENODEV)) } else { Ok(text(name)) }
}

fn errno_of_no_name(errno: Errno) -> Errno {
    match errno {
        Errno(libc::ENODEV) => Errno(libc::ENXIO),
        errno => errno,
    }
}
