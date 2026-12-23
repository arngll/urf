// SPDX-License-Identifier: ISC

use libc::{c_int, c_uint, c_void, iovec, mmsghdr, msghdr, size_t, sockaddr, socklen_t, ssize_t};
use rax25_wire::{Head, LONGEST_MESSAGE};

use crate::errno::{Errno, returned};
use crate::kernel;
use crate::memory::{self, shell::Mapping};
use crate::owner::{self, Owner};
use crate::service::{self, MOST_DATA_BUFFERS};
use crate::socket::{LONGEST_ADDRESS, given_address};

#[cfg(test)]
mod tests;

struct Outgoing {
    address: *const c_void,
    address_length: socklen_t,
    buffers: *const iovec,
    count: usize,
}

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
        return returned(sendto_ours(fd, buffer, length, flags, address, address_length));
    }
    // SAFETY: The caller of `sendto` must pass a `buffer` and an `address` that
    // are valid for reads of the lengths passed with them. We pass all of them
    // on unchanged.
    unsafe { kernel::sendto(fd, buffer, length, flags, address, address_length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendmsg(fd: c_int, message: *const msghdr, flags: c_int) -> ssize_t {
    if !message.is_null() {
        // SAFETY: `message` is not null, so the caller of `sendmsg` must have
        // passed a pointer to a `msghdr`, which is what `read` needs.
        let outgoing = unsafe { Outgoing::read(message) };
        if outgoing.names_address() && matches!(owner::of(fd), Owner::Ours(_)) {
            // SAFETY: `outgoing` is from the caller's `msghdr`, and the
            // contract of `sendmsg` makes the buffers it names valid for reads.
            return returned(unsafe { sendmsg_ours(fd, &outgoing, flags) });
        }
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

fn sendto_ours(
    fd: c_int,
    buffer: *const c_void,
    length: size_t,
    flags: c_int,
    address: *const sockaddr,
    address_length: socklen_t,
) -> Result<ssize_t, Errno> {
    let address = given_address(address.cast(), address_length)?;
    let payload = memory::given(buffer, length)?;
    let sent = service::forward(fd, Head::send_to(flags, address_length), &[address, payload])?;
    Ok(sent as ssize_t)
}

unsafe fn sendmsg_ours(fd: c_int, message: &Outgoing, flags: c_int) -> Result<ssize_t, Errno> {
    if c_int::try_from(message.address_length).is_err() {
        return Err(Errno(libc::EINVAL));
    }
    let address_length = message.address_length.min(LONGEST_ADDRESS as socklen_t);
    let address = given_address(message.address, address_length)?;
    if message.count > kernel::UIO_MAXIOV {
        return Err(Errno(libc::EMSGSIZE));
    }
    if message.count != 0 && message.buffers.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    let head = Head::send_to(flags, address_length);
    let sent = if message.count < MOST_DATA_BUFFERS {
        // SAFETY: The caller of `sendmsg_ours` promises that `message` names
        // valid buffers, and we checked above that there are few enough.
        unsafe { forward_buffers(fd, head, address, message) }?
    } else {
        // SAFETY: The caller of `sendmsg_ours` promises that `message` names
        // valid buffers, which is what `forward_gathered` needs.
        unsafe { forward_gathered(fd, head, address, message) }?
    };
    Ok(sent as ssize_t)
}

unsafe fn forward_buffers(
    fd: c_int,
    head: Head,
    address: iovec,
    message: &Outgoing,
) -> Result<c_int, Errno> {
    let mut data = [memory::NONE; MOST_DATA_BUFFERS];
    data[0] = address;
    for (index, buffer) in data[1..=message.count].iter_mut().enumerate() {
        // SAFETY: The caller of `forward_buffers` promises that `buffers`
        // addresses `count` valid `iovec` structures, and `index` is less than
        // `count`. We only read them, as other threads may be doing.
        *buffer = unsafe { message.buffers.add(index).read() };
    }
    service::forward(fd, head, &data[..=message.count])
}

unsafe fn forward_gathered(
    fd: c_int,
    head: Head,
    address: iovec,
    message: &Outgoing,
) -> Result<c_int, Errno> {
    // SAFETY: The caller of `forward_gathered` promises that `buffers`
    // addresses `count` valid `iovec` structures.
    let length = unsafe { memory::total_length(message.buffers, message.count) };
    if length > LONGEST_MESSAGE {
        return Err(Errno(libc::EMSGSIZE));
    }
    let mapping = Mapping::new(length)?;
    // SAFETY: The caller of `forward_gathered` promises that `buffers`
    // addresses `count` valid `iovec` structures, each naming memory that is
    // valid for reads.
    let sent = unsafe { mapping.gather(message.buffers, message.count) }
        .and_then(|payload| service::forward(fd, head, &[address, payload]));
    mapping.unmap();
    sent
}

unsafe fn sendmmsg_ours(
    fd: c_int,
    messages: *mut mmsghdr,
    count: c_uint,
    flags: c_int,
) -> Result<c_int, Errno> {
    if count != 0 && messages.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    let saved_errno = Errno::last();
    let mut sent = 0;
    for index in 0..(count as usize).min(kernel::UIO_MAXIOV) {
        // SAFETY: The caller of `sendmmsg_ours` promises `count` valid
        // `mmsghdr` structures at `messages`, and `index` is less than `count`.
        let entry = unsafe { messages.add(index) };
        // SAFETY: `entry` is one of the caller's `mmsghdr` structures, and the
        // contract of `sendmmsg` makes the address and the buffers its
        // `msg_hdr` names valid for reads.
        match unsafe { send_one(fd, &raw const (*entry).msg_hdr, flags) } {
            // SAFETY: The caller of `sendmmsg_ours` promises that we may write
            // the `msg_len` of each of its structures.
            Ok(length) => unsafe { (*entry).msg_len = length as c_uint },
            Err(errno) if sent == 0 => return Err(errno),
            Err(_) => break,
        }
        sent += 1;
    }
    saved_errno.set();
    Ok(sent)
}

unsafe fn send_one(fd: c_int, message: *const msghdr, flags: c_int) -> Result<ssize_t, Errno> {
    // SAFETY: The caller of `send_one` promises that `message` points to a
    // `msghdr`, which is what `read` needs.
    let outgoing = unsafe { Outgoing::read(message) };
    if outgoing.names_address() {
        // SAFETY: `outgoing` is from what the caller of `send_one` passed, and
        // `sendmsg_ours` needs the same of the buffers it names.
        return unsafe { sendmsg_ours(fd, &outgoing, flags) };
    }
    // SAFETY: `message` points to a `msghdr`, and the caller of `send_one`
    // promises that the buffers it names are valid for reads.
    let sent = unsafe { kernel::sendmsg(fd, message, flags) };
    if sent < 0 {
        return Err(Errno::last());
    }
    Ok(sent)
}

impl Outgoing {
    unsafe fn read(message: *const msghdr) -> Self {
        // SAFETY: The caller of `read` promises that `message` points to a
        // `msghdr`. We read only the four fields that the caller of `sendmsg`
        // must set, and make no reference to the structure, whose `msg_flags`
        // need not be initialized.
        unsafe {
            Self {
                address: (*message).msg_name,
                address_length: (*message).msg_namelen,
                buffers: (*message).msg_iov,
                count: (*message).msg_iovlen as _,
            }
        }
    }

    fn names_address(&self) -> bool {
        !self.address.is_null() && self.address_length != 0
    }
}
