// SPDX-License-Identifier: ISC

use libc::{c_int, c_uint, c_void, mmsghdr, msghdr, size_t, sockaddr, socklen_t, ssize_t};
use rax25_wire::Call;

use crate::errno::{Errno, returned};
use crate::kernel;
use crate::memory;
use crate::owner::{self, Owner};
use crate::service;
use crate::socket::{LONGEST_ADDRESS, address_octets};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendto(
    fd: c_int,
    buffer: *const c_void,
    length: size_t,
    flags: c_int,
    address: *const sockaddr,
    address_length: socklen_t,
) -> ssize_t {
    if !address.is_null() && matches!(owner::of(fd), Owner::Ours(_)) {
        return returned(unsafe {
            sendto_ours(fd, buffer, length, flags, address, address_length)
        });
    }
    unsafe { kernel::sendto(fd, buffer, length, flags, address, address_length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendmsg(fd: c_int, message: *const msghdr, flags: c_int) -> ssize_t {
    if let Some(message) = unsafe { message.as_ref() }
        && names_address(message)
        && matches!(owner::of(fd), Owner::Ours(_))
    {
        return returned(unsafe { sendmsg_ours(fd, message, flags) });
    }
    unsafe { kernel::sendmsg(fd, message, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendmmsg(
    fd: c_int,
    messages: *mut mmsghdr,
    count: c_uint,
    flags: c_int,
) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => unsafe { kernel::sendmmsg(fd, messages, count, flags) },
        Owner::Ours(_) => returned(unsafe { sendmmsg_ours(fd, messages, count, flags) }),
    }
}

unsafe fn sendto_ours(
    fd: c_int,
    buffer: *const c_void,
    length: size_t,
    flags: c_int,
    address: *const sockaddr,
    address_length: socklen_t,
) -> Result<ssize_t, Errno> {
    let address = unsafe { address_octets(address, address_length) }?.to_vec();
    let payload = unsafe { memory::octets(buffer, length) }?.to_vec();
    service::forward(fd, Call::SendTo { flags, address, payload }).map(|sent| sent as ssize_t)
}

unsafe fn sendmsg_ours(fd: c_int, message: &msghdr, flags: c_int) -> Result<ssize_t, Errno> {
    if c_int::try_from(message.msg_namelen).is_err() {
        return Err(Errno(libc::EINVAL));
    }
    let named = message.msg_namelen.min(LONGEST_ADDRESS as socklen_t);
    let address = unsafe { address_octets(message.msg_name.cast(), named) }?.to_vec();
    let payload = unsafe { gather_payload(message) }?;
    service::forward(fd, Call::SendTo { flags, address, payload }).map(|sent| sent as ssize_t)
}

unsafe fn sendmmsg_ours(
    fd: c_int,
    messages: *mut mmsghdr,
    count: c_uint,
    flags: c_int,
) -> Result<c_int, Errno> {
    let saved_errno = Errno::last();
    let entries = unsafe { memory::entries(messages, (count as usize).min(kernel::UIO_MAXIOV)) }?;
    let mut sent = 0;
    for entry in entries {
        match unsafe { send_one(fd, &entry.msg_hdr, flags) } {
            Ok(length) => entry.msg_len = length as c_uint,
            Err(errno) if sent == 0 => return Err(errno),
            Err(_) => break,
        }
        sent += 1;
    }
    saved_errno.set();
    Ok(sent)
}

unsafe fn send_one(fd: c_int, message: &msghdr, flags: c_int) -> Result<ssize_t, Errno> {
    if names_address(message) {
        return unsafe { sendmsg_ours(fd, message, flags) };
    }
    let sent = unsafe { kernel::sendmsg(fd, message, flags) };
    if sent < 0 {
        return Err(Errno::last());
    }
    Ok(sent)
}

fn names_address(message: &msghdr) -> bool {
    !message.msg_name.is_null() && message.msg_namelen != 0
}

unsafe fn gather_payload(message: &msghdr) -> Result<Vec<u8>, Errno> {
    let count: usize = message.msg_iovlen as _;
    if count > kernel::UIO_MAXIOV {
        return Err(Errno(libc::EMSGSIZE));
    }
    let buffers = unsafe { memory::entries(message.msg_iov, count) }?;
    let mut payload = Vec::new();
    for buffer in buffers.iter() {
        payload.extend_from_slice(unsafe { memory::octets(buffer.iov_base, buffer.iov_len) }?);
    }
    Ok(payload)
}
