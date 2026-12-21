// SPDX-License-Identifier: ISC

use std::ffi::CStr;
use std::{mem, ptr};

use libc::{c_char, c_int, c_uint, c_ulong, ifreq};

use crate::errno::Errno;
use crate::ioctl;
use crate::kernel::{self, Descriptor};
use crate::memory;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn if_nametoindex(name: *const c_char) -> c_uint {
    let mut request: ifreq = unsafe { mem::zeroed() };
    let answered = unsafe { set_ifr_name(&mut request, name) }
        .and_then(|()| interface_ioctl(libc::SIOCGIFINDEX, &mut request));
    match answered {
        Ok(()) => unsafe { request.ifr_ifru.ifru_ifindex as c_uint },
        Err(errno) => {
            errno.set();
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn if_indextoname(index: c_uint, name: *mut c_char) -> *mut c_char {
    let mut request: ifreq = unsafe { mem::zeroed() };
    request.ifr_ifru.ifru_ifindex = index as c_int;
    let copied = interface_ioctl(libc::SIOCGIFNAME, &mut request).and_then(|()| {
        let found = request.ifr_name.map(|octet| octet as u8);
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

unsafe fn set_ifr_name(request: &mut ifreq, name: *const c_char) -> Result<(), Errno> {
    if name.is_null() {
        return Err(Errno(libc::EFAULT));
    }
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
    if unsafe { ioctl::interface(socket.raw(), number, (&raw mut *request).cast()) } < 0 {
        return Err(Errno::last());
    }
    Ok(())
}
