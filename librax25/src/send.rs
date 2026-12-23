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
        // SAFETY: The caller of `sendto` must pass a `buffer` that is valid for
        // reads of `length` octets and an `address` that is valid for reads of
        // `address_length`. `sendto_ours` needs the same.
        return returned(unsafe {
            sendto_ours(fd, buffer, length, flags, address, address_length)
        });
    }
    // SAFETY: The caller of `sendto` must pass a `buffer` and an `address` that
    // are valid for reads of the lengths passed with them. We pass all of them
    // on unchanged.
    unsafe { kernel::sendto(fd, buffer, length, flags, address, address_length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendmsg(fd: c_int, message: *const msghdr, flags: c_int) -> ssize_t {
    // SAFETY: The caller of `sendmsg` must pass a pointer to a `msghdr`, which
    // nothing may change during the call. `as_ref` checks for null.
    if let Some(message) = unsafe { message.as_ref() }
        && names_address(message)
        && matches!(owner::of(fd), Owner::Ours(_))
    {
        // SAFETY: `message` is the caller's `msghdr`, and the contract of
        // `sendmsg` makes the address and the buffers it names valid for reads.
        return returned(unsafe { sendmsg_ours(fd, message, flags) });
    }
    // SAFETY: `message` is the pointer the caller passed to `sendmsg`, and we
    // pass it on unchanged.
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
        // SAFETY: The caller of `sendmmsg` must pass `count` valid `mmsghdr`
        // structures at `messages`. We pass both on unchanged.
        Owner::Kernel => unsafe { kernel::sendmmsg(fd, messages, count, flags) },
        // SAFETY: The caller of `sendmmsg` must pass `count` valid `mmsghdr`
        // structures at `messages`, whose `msg_len` the call may write.
        // `sendmmsg_ours` needs the same.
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
    // SAFETY: The caller of `sendto_ours` promises that `address` is valid for
    // reads of `address_length` octets. We copy them at once and do not keep
    // the slice.
    let address = unsafe { address_octets(address, address_length) }?.to_vec();
    // SAFETY: The caller of `sendto_ours` promises that `buffer` is valid for
    // reads of `length` octets. We copy them at once and do not keep the slice.
    let payload = unsafe { memory::octets(buffer, length) }?.to_vec();
    service::forward(fd, Call::SendTo { flags, address, payload }).map(|sent| sent as ssize_t)
}

unsafe fn sendmsg_ours(fd: c_int, message: &msghdr, flags: c_int) -> Result<ssize_t, Errno> {
    if c_int::try_from(message.msg_namelen).is_err() {
        return Err(Errno(libc::EINVAL));
    }
    let named = message.msg_namelen.min(LONGEST_ADDRESS as socklen_t);
    // SAFETY: The caller of `sendmsg_ours` promises that `msg_name` is valid
    // for reads of `msg_namelen` octets, and `named` is no greater. We copy
    // them at once.
    let address = unsafe { address_octets(message.msg_name.cast(), named) }?.to_vec();
    // SAFETY: The caller of `sendmsg_ours` promises that `message` names valid
    // buffers, which is what `gather_payload` needs.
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
    // SAFETY: The caller of `sendmmsg_ours` promises `count` valid `mmsghdr`
    // structures at `messages`, and we take no more than that. The call writes
    // to them, so no other thread may use them while it runs.
    let entries = unsafe { memory::entries(messages, (count as usize).min(kernel::UIO_MAXIOV)) }?;
    let mut sent = 0;
    for entry in entries {
        // SAFETY: `entry` is one of the caller's `mmsghdr` structures, and the
        // contract of `sendmmsg` makes the address and the buffers its
        // `msg_hdr` names valid for reads.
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
        // SAFETY: `message` is what the caller of `send_one` passed, and
        // `sendmsg_ours` needs the same of it.
        return unsafe { sendmsg_ours(fd, message, flags) };
    }
    // SAFETY: `message` is a reference to a `msghdr`, and the caller of
    // `send_one` promises that the buffers it names are valid for reads.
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
    // SAFETY: The caller of `gather_payload` promises that `msg_iov` addresses
    // `msg_iovlen` valid `iovec` structures. `entries` also needs that nothing
    // else uses them meanwhile. We only read them, but the contract of
    // `sendmsg` does not stop another thread from reading the same array, so
    // that much we assume.
    let buffers = unsafe { memory::entries(message.msg_iov, count) }?;
    let mut payload = Vec::new();
    for buffer in buffers.iter() {
        // SAFETY: `buffer` is one of the caller's `iovec` structures, so
        // `iov_base` is valid for reads of `iov_len` octets. We copy them at
        // once and do not keep the slice.
        payload.extend_from_slice(unsafe { memory::octets(buffer.iov_base, buffer.iov_len) }?);
    }
    Ok(payload)
}
