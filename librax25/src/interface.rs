// SPDX-License-Identifier: ISC

use std::ffi::{CStr, CString};
use std::{mem, ptr};

use libc::{c_char, c_int, c_uint, c_ulong, ifreq};

use crate::descriptor::Descriptor;
use crate::errno::Errno;
use crate::file;
use crate::ioctl;
use crate::kernel;
use crate::memory;
use crate::ports::Interface;

#[cfg(test)]
mod tests;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn if_nametoindex(name: *const c_char) -> c_uint {
    // SAFETY: `ifreq` holds integers, a union of integers and structures of
    // integers, and a raw pointer. All of them may be zero.
    let mut request: ifreq = unsafe { mem::zeroed() };
    // SAFETY: The caller of `if_nametoindex` must pass a null-terminated
    // string, and `set_ifr_name` requires nothing else of a pointer that is not
    // null. It checks for null itself.
    let answered = unsafe { set_ifr_name(&mut request, name) }
        .and_then(|()| interface_ioctl(libc::SIOCGIFINDEX, &mut request));
    match answered {
        // SAFETY: `request` started as zeros, so every octet of the union is
        // initialized, and an `ifru_ifindex` may have any bit pattern.
        Ok(()) => unsafe { request.ifr_ifru.ifru_ifindex as c_uint },
        Err(errno) => {
            errno.set();
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn if_indextoname(index: c_uint, name: *mut c_char) -> *mut c_char {
    // SAFETY: `ifreq` holds integers, a union of integers and structures of
    // integers, and a raw pointer. All of them may be zero.
    let mut request: ifreq = unsafe { mem::zeroed() };
    request.ifr_ifru.ifru_ifindex = index as c_int;
    let copied = interface_ioctl(libc::SIOCGIFNAME, &mut request).and_then(|()| {
        let found = request.ifr_name.map(|octet| octet as u8);
        // SAFETY: The caller of `if_indextoname` must pass a buffer of at least
        // `IF_NAMESIZE` octets. `found` is as long as `ifr_name`, which is that
        // size, and is our own copy, so the two do not overlap.
        unsafe { memory::write(&found, name.cast()) }
    });
    match copied {
        Ok(()) => name,
        Err(Errno(libc::ENODEV)) => {
            Errno(libc::ENXIO).set();
            ptr::null_mut()
        }
        Err(errno) => {
            errno.set();
            ptr::null_mut()
        }
    }
}

pub(crate) fn up() -> Vec<Interface> {
    let Ok(listing) = file::contents(c"/proc/net/dev") else { return Vec::new() };
    let names = listing.split(|&octet| octet == b'\n').filter_map(|line| {
        let colon = line.iter().rposition(|&octet| octet == b':')?;
        CString::new(line[..colon].trim_ascii()).ok()
    });
    names.filter_map(interface_if_up).collect()
}

fn interface_if_up(name: CString) -> Option<Interface> {
    // SAFETY: `ifreq` holds integers, a union of integers and structures of
    // integers, and a raw pointer. All of them may be zero.
    let mut request: ifreq = unsafe { mem::zeroed() };
    // SAFETY: `name` is a `CString`, so its pointer is to a null-terminated
    // string.
    unsafe { set_ifr_name(&mut request, name.as_ptr()) }.ok()?;
    interface_ioctl(libc::SIOCGIFFLAGS, &mut request).ok()?;
    // SAFETY: `request` started as zeros, so every octet of the union is
    // initialized, and an `ifru_flags` may have any bit pattern.
    let flags = unsafe { request.ifr_ifru.ifru_flags };
    if c_int::from(flags) & libc::IFF_UP == 0 {
        return None;
    }
    interface_ioctl(libc::SIOCGIFHWADDR, &mut request).ok()?;
    // SAFETY: `request` started as zeros, so every octet of the union is
    // initialized, and a `sockaddr` may have any bit pattern.
    let hardware = unsafe { request.ifr_ifru.ifru_hwaddr };
    let address = hardware.sa_data.map(|octet| octet as u8);
    Some(Interface { name, kind: hardware.sa_family, address })
}

unsafe fn set_ifr_name(request: &mut ifreq, name: *const c_char) -> Result<(), Errno> {
    if name.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    // SAFETY: `name` is not null, as we checked above, and the caller of
    // `set_ifr_name` promises that it is a null-terminated string. We are done
    // with it before we return.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    if name.len() >= request.ifr_name.len() {
        return Err(Errno(libc::ENODEV));
    }
    for (slot, octet) in request.ifr_name.iter_mut().zip(name) {
        *slot = *octet as c_char;
    }
    Ok(())
}

fn interface_ioctl(number: c_ulong, request: &mut ifreq) -> Result<(), Errno> {
    let fd = kernel::socket(libc::AF_UNIX, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
    if fd < 0 {
        return Err(Errno::last());
    }
    let socket = Descriptor::new(fd);
    // SAFETY: `request` is an `ifreq`, which is what every request we are
    // called with, `SIOCGIFINDEX`, `SIOCGIFNAME`, `SIOCGIFFLAGS` and
    // `SIOCGIFHWADDR`, reads and writes. We have borrowed it mutably, so
    // nothing else uses it during the call.
    let answered = unsafe { ioctl::interface(socket.raw(), number, (&raw mut *request).cast()) };
    let errno = Errno::last();
    socket.close();
    if answered < 0 { Err(errno) } else { Ok(()) }
}
