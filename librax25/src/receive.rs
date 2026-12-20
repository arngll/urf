// SPDX-License-Identifier: ISC

use std::mem;

use libc::{
    c_int, c_uint, c_void, iovec, mmsghdr, msghdr, size_t, sockaddr, socklen_t, ssize_t, timespec,
};
use rax25_wire::{Call, Reply};

use crate::errno::{Errno, returned};
use crate::kernel::{self, Descriptor};
use crate::memory;
use crate::owner::{self, Owner};
use crate::service::{self, Rights};
use crate::socket::{LONGEST_ADDRESS, copy_out};

#[cfg(target_env = "gnu")]
unsafe extern "C" {
    fn __chk_fail() -> !;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn recvfrom(
    fd: c_int,
    buffer: *mut c_void,
    length: size_t,
    flags: c_int,
    address: *mut sockaddr,
    address_length: *mut socklen_t,
) -> ssize_t {
    match owner::of(fd) {
        Owner::Kernel => unsafe {
            kernel::recvfrom(fd, buffer, length, flags, address, address_length)
        },
        Owner::Ours(_) => {
            returned(unsafe { recvfrom_ours(fd, buffer, length, flags, address, address_length) })
        }
    }
}

#[cfg(target_env = "gnu")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __recvfrom_chk(
    fd: c_int,
    buffer: *mut c_void,
    length: size_t,
    room: size_t,
    flags: c_int,
    address: *mut sockaddr,
    address_length: *mut socklen_t,
) -> ssize_t {
    if length > room {
        unsafe { __chk_fail() }
    }
    unsafe { recvfrom(fd, buffer, length, flags, address, address_length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn recvmsg(fd: c_int, message: *mut msghdr, flags: c_int) -> ssize_t {
    match owner::of(fd) {
        Owner::Kernel => unsafe { kernel::recvmsg(fd, message, flags) },
        Owner::Ours(_) => returned(unsafe { recvmsg_ours(fd, message, flags) }),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn recvmmsg(
    fd: c_int,
    messages: *mut mmsghdr,
    count: c_uint,
    flags: c_int,
    timeout: *mut timespec,
) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => unsafe { kernel::recvmmsg(fd, messages, count, flags, timeout) },
        Owner::Ours(_) => returned(unsafe { recvmmsg_ours(fd, messages, count, flags, timeout) }),
    }
}

unsafe fn recvfrom_ours(
    fd: c_int,
    buffer: *mut c_void,
    length: size_t,
    flags: c_int,
    address: *mut sockaddr,
    address_length: *mut socklen_t,
) -> Result<ssize_t, Errno> {
    let mut data = iovec { iov_base: buffer, iov_len: length };
    let mut message: msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &raw mut data;
    message.msg_iovlen = 1;
    if !address.is_null() {
        let room = unsafe { address_length.as_ref() }.ok_or(Errno(libc::EFAULT))?;
        message.msg_name = address.cast();
        message.msg_namelen = *room;
    }
    let received = unsafe { recvmsg_ours(fd, &raw mut message, flags) }?;
    if !address.is_null() {
        unsafe { *address_length = message.msg_namelen };
    }
    Ok(received)
}

unsafe fn recvmsg_ours(fd: c_int, message: *mut msghdr, flags: c_int) -> Result<ssize_t, Errno> {
    let caller = unsafe { message.as_mut() }.ok_or(Errno(libc::EFAULT))?;
    let mut rights = Rights::new();
    let mut ours = carrying(caller, &mut rights);
    let received = unsafe { kernel::recvmsg(fd, &raw mut ours, flags | libc::MSG_CMSG_CLOEXEC) };
    if received < 0 {
        return Err(Errno::last());
    }
    let attached = rights.attached(&ours);
    unsafe { handed_back(fd, flags, caller, &ours, attached) }?;
    Ok(received)
}

unsafe fn recvmmsg_ours(
    fd: c_int,
    messages: *mut mmsghdr,
    count: c_uint,
    flags: c_int,
    timeout: *mut timespec,
) -> Result<c_int, Errno> {
    let callers = unsafe { memory::entries(messages, (count as usize).min(kernel::UIO_MAXIOV)) }?;
    let mut rights: Vec<Rights> = callers.iter().map(|_| Rights::new()).collect();
    let mut ours: Vec<mmsghdr> = callers
        .iter()
        .zip(&mut rights)
        .map(|(caller, rights)| mmsghdr { msg_hdr: carrying(&caller.msg_hdr, rights), msg_len: 0 })
        .collect();
    let count = ours.len() as c_uint;
    let received = unsafe {
        kernel::recvmmsg(fd, ours.as_mut_ptr(), count, flags | libc::MSG_CMSG_CLOEXEC, timeout)
    };
    let Ok(taken) = usize::try_from(received) else { return Err(Errno::last()) };
    let attached: Vec<Option<Descriptor>> = ours
        .iter()
        .zip(&rights)
        .take(taken)
        .map(|(ours, rights)| rights.attached(&ours.msg_hdr))
        .collect();
    for ((caller, ours), attached) in callers.iter_mut().zip(&ours).zip(attached) {
        caller.msg_len = ours.msg_len;
        unsafe { handed_back(fd, flags, &mut caller.msg_hdr, &ours.msg_hdr, attached) }?;
    }
    Ok(received)
}

fn carrying(caller: &msghdr, rights: &mut Rights) -> msghdr {
    let mut ours: msghdr = unsafe { mem::zeroed() };
    ours.msg_iov = caller.msg_iov;
    ours.msg_iovlen = caller.msg_iovlen;
    rights.room_in(&mut ours);
    ours
}

unsafe fn handed_back(
    fd: c_int,
    flags: c_int,
    caller: &mut msghdr,
    ours: &msghdr,
    attached: Option<Descriptor>,
) -> Result<(), Errno> {
    let ours_alone = libc::MSG_CTRUNC | (libc::MSG_CMSG_CLOEXEC & !flags);
    caller.msg_flags = ours.msg_flags & !ours_alone;
    caller.msg_controllen = 0;
    if caller.msg_name.is_null() {
        return Ok(());
    }
    let address = match attached {
        Some(file) => address_in(&file)?,
        None => peer(fd),
    };
    unsafe { copy_out(&address, caller.msg_name, &raw mut caller.msg_namelen) }
}

fn address_in(file: &Descriptor) -> Result<Vec<u8>, Errno> {
    let mut address = vec![0; LONGEST_ADDRESS];
    let Ok(read) = usize::try_from(kernel::pread(file.raw(), &mut address, 0)) else {
        return Err(Errno::last());
    };
    address.truncate(read);
    Ok(address)
}

fn peer(fd: c_int) -> Vec<u8> {
    match service::call(fd, Call::GetPeerName) {
        Ok(Reply::Done { data, .. }) => data,
        Ok(Reply::Failed { .. } | Reply::Fill) | Err(_) => Vec::new(),
    }
}
