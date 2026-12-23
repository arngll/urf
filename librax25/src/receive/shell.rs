// SPDX-License-Identifier: ISC

use std::mem;

use libc::{
    c_int, c_uint, c_void, iovec, mmsghdr, msghdr, size_t, sockaddr, socklen_t, ssize_t, timespec,
};
use rax25_wire::{Head, Kind, Monotonic};

use super::{
    Attached, Empty, attached, check_name_length, deadline, empty, flags_for_caller, flags_of_next,
    found_no_message, kept_for_next_call, read_nothing, time_left,
};
use crate::descriptor::Descriptor;
use crate::errno::{Errno, returned};
use crate::owner::{self, Owner};
use crate::service::{self, Rights};
use crate::socket::{LONGEST_ADDRESS, copy_out};
use crate::{clock, kernel, memory};

#[cfg(target_env = "gnu")]
unsafe extern "C" {
    fn __chk_fail() -> !;
}

#[derive(Clone, Copy)]
struct Receive {
    fd: c_int,
    flags: c_int,
    entered: Monotonic,
}

#[expect(invalid_runtime_symbol_definitions)]
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn read(fd: c_int, buffer: *mut c_void, length: size_t) -> ssize_t {
    let receive = Receive::start(fd, 0);
    // SAFETY: The caller of `read` must pass a `buffer` that is valid for
    // writes of `length` octets, and we pass both on unchanged.
    let received = unsafe { kernel::read(fd, buffer, length) };
    receive.complete(length, received)
}

#[cfg(target_env = "gnu")]
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn __read_chk(
    fd: c_int,
    buffer: *mut c_void,
    length: size_t,
    buffer_length: size_t,
) -> ssize_t {
    if length > buffer_length {
        // SAFETY: `__chk_fail` takes no arguments and has no preconditions. It
        // ends the program and does not return, as we declared.
        unsafe { __chk_fail() }
    }
    // SAFETY: The caller of `__read_chk` makes the promises that the caller of
    // `read` does, and we pass its arguments on unchanged.
    unsafe { read(fd, buffer, length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn readv(fd: c_int, buffers: *const iovec, count: c_int) -> ssize_t {
    let receive = Receive::start(fd, 0);
    // SAFETY: The caller of `readv` must pass `count` valid `iovec` structures
    // at `buffers`, and we pass both on unchanged.
    let received = unsafe { kernel::readv(fd, buffers, count) };
    if received != 0 {
        return received;
    }
    // SAFETY: `kernel::readv` succeeded, so `count` is one the kernel accepts,
    // and the caller of `readv` must have passed that many valid `iovec`
    // structures.
    let asked = unsafe { requested_length(buffers, count) };
    receive.complete(asked, received)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn recv(
    fd: c_int,
    buffer: *mut c_void,
    length: size_t,
    flags: c_int,
) -> ssize_t {
    let receive = Receive::start(fd, flags);
    let mut data = iovec { iov_base: buffer, iov_len: length };
    let mut rights = Rights::new();
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut message: msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &raw mut data;
    message.msg_iovlen = 1;
    rights.set_control_for_receiving(&mut message);
    // SAFETY: `message` names `rights`, with a length that is no greater than
    // its size, and the caller's `buffer`, which the contract of `recv` makes
    // valid for writes of `length` octets. `message`, `data` and `rights` are
    // locals that outlive the call.
    let received = unsafe { kernel::recvmsg(fd, &raw mut message, flags | libc::MSG_CMSG_CLOEXEC) };
    if received >= 0
        && let Some(attached) = rights.attached(&message)
    {
        return receive.complete_with_attached(received, attached);
    }
    receive.complete(length, received)
}

#[cfg(target_env = "gnu")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __recv_chk(
    fd: c_int,
    buffer: *mut c_void,
    length: size_t,
    buffer_length: size_t,
    flags: c_int,
) -> ssize_t {
    if length > buffer_length {
        // SAFETY: `__chk_fail` takes no arguments and has no preconditions. It
        // ends the program and does not return, as we declared.
        unsafe { __chk_fail() }
    }
    // SAFETY: The caller of `__recv_chk` makes the promises that the caller of
    // `recv` does, and we pass its arguments on unchanged.
    unsafe { recv(fd, buffer, length, flags) }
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
        // SAFETY: The caller of `recvfrom` must pass a `buffer` that is valid
        // for writes of `length` octets, and an `address` that is null or valid
        // for writes of `*address_length`. We pass all of them on unchanged.
        Owner::Kernel => unsafe {
            kernel::recvfrom(fd, buffer, length, flags, address, address_length)
        },
        // SAFETY: The caller of `recvfrom` must pass a `buffer` that is valid
        // for writes of `length` octets, and an `address` that is null or valid
        // for writes of `*address_length`. `recvfrom_ours` needs the same.
        Owner::Ours(name) => returned(unsafe {
            recvfrom_ours(fd, name.kind, buffer, length, flags, address, address_length)
        }),
    }
}

#[cfg(target_env = "gnu")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __recvfrom_chk(
    fd: c_int,
    buffer: *mut c_void,
    length: size_t,
    buffer_length: size_t,
    flags: c_int,
    address: *mut sockaddr,
    address_length: *mut socklen_t,
) -> ssize_t {
    if length > buffer_length {
        // SAFETY: `__chk_fail` takes no arguments and has no preconditions. It
        // ends the program and does not return, as we declared.
        unsafe { __chk_fail() }
    }
    // SAFETY: The caller of `__recvfrom_chk` makes the promises that the caller
    // of `recvfrom` does, and we pass its arguments on unchanged.
    unsafe { recvfrom(fd, buffer, length, flags, address, address_length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn recvmsg(fd: c_int, message: *mut msghdr, flags: c_int) -> ssize_t {
    match owner::of(fd) {
        // SAFETY: The caller of `recvmsg` must pass a valid `msghdr` that the
        // call may write, and we pass it on unchanged.
        Owner::Kernel => unsafe { kernel::recvmsg(fd, message, flags) },
        // SAFETY: The caller of `recvmsg` must pass a valid `msghdr` that the
        // call may write, which is what `recvmsg_ours` needs.
        Owner::Ours(name) => returned(unsafe { recvmsg_ours(fd, name.kind, message, flags) }),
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
        // SAFETY: The caller of `recvmmsg` must pass `count` valid `mmsghdr`
        // structures at `messages`, and a `timeout` that is null or valid. We
        // pass them on unchanged.
        Owner::Kernel => unsafe { kernel::recvmmsg(fd, messages, count, flags, timeout) },
        Owner::Ours(name) => {
            // SAFETY: The caller of `recvmmsg` must pass `count` valid
            // `mmsghdr` structures at `messages`, and a `timeout` that is null
            // or valid. `recvmmsg_ours` needs the same.
            returned(unsafe { recvmmsg_ours(fd, name.kind, messages, count, flags, timeout) })
        }
    }
}

unsafe fn recvfrom_ours(
    fd: c_int,
    kind: Kind,
    buffer: *mut c_void,
    length: size_t,
    flags: c_int,
    address: *mut sockaddr,
    address_length: *mut socklen_t,
) -> Result<ssize_t, Errno> {
    let mut data = iovec { iov_base: buffer, iov_len: length };
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut message: msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &raw mut data;
    message.msg_iovlen = 1;
    if !address.is_null() {
        // SAFETY: `address` is not null, so the contract of `recvfrom` makes
        // `address_length` valid for reads. `as_ref` checks for null, and we
        // copy the value.
        let address_space = unsafe { address_length.as_ref() }.ok_or(Errno(libc::EFAULT))?;
        message.msg_name = address.cast();
        message.msg_namelen = *address_space;
    }
    // SAFETY: `message` is a local that names the caller's `buffer`, with its
    // `length`, and the caller's `address`, with the length read from
    // `address_length`. The caller of `recvfrom_ours` promises that both are
    // valid for writes.
    let received = unsafe { receive_message(fd, kind, &raw mut message, flags) }?;
    if !address.is_null() {
        // SAFETY: `address` is not null, so we have read `address_length` above
        // and know that it is not null either. The contract of `recvfrom` makes
        // it valid for writes.
        unsafe { *address_length = message.msg_namelen };
    }
    Ok(received)
}

unsafe fn recvmsg_ours(
    fd: c_int,
    kind: Kind,
    message: *mut msghdr,
    flags: c_int,
) -> Result<ssize_t, Errno> {
    if message.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    // SAFETY: `message` is not null, so the caller of `recvmsg_ours` promises
    // that it is a valid `msghdr`. We read only two fields that the caller of
    // `recvmsg` must set, and make no reference to the structure, whose
    // `msg_flags` need not be initialized.
    unsafe { check_name_length((*message).msg_name, (*message).msg_namelen) }?;
    // SAFETY: `message` is not null, and the caller of `recvmsg_ours` promises
    // that it is then a valid `msghdr` that we may write, which is what
    // `receive_message` needs.
    unsafe { receive_message(fd, kind, message, flags) }
}

unsafe fn receive_message(
    fd: c_int,
    kind: Kind,
    message: *mut msghdr,
    flags: c_int,
) -> Result<ssize_t, Errno> {
    let mut rights = Rights::new();
    // SAFETY: The caller of `receive_message` promises that `message` is a
    // valid `msghdr`, which is what `with_our_control` needs.
    let mut ours = unsafe { with_our_control(message, &mut rights) };
    let receive = Receive::start(fd, flags);
    // SAFETY: `ours` names the caller's data buffers, which the contract of
    // `recvmsg` makes valid for writes, and `rights`, with a length that is no
    // greater than its size. `ours` and `rights` are locals that outlive the
    // call.
    let received = unsafe { kernel::recvmsg(fd, &raw mut ours, flags | libc::MSG_CMSG_CLOEXEC) };
    if received < 0 {
        return Err(Errno::last());
    }
    let attached = rights.attached(&ours);
    let attached = attached.map(|attached| receive.address_file(kind, attached)).transpose()?;
    if received == 0 && attached.is_none() {
        // SAFETY: `ours` has the caller's `msg_iov` and `msg_iovlen`, and the
        // kernel has just accepted them.
        unsafe { receive.empty_message(kind, &ours) }?;
    }
    // SAFETY: `message` is the caller's `msghdr`, which the caller of
    // `receive_message` promises we may write, with a `msg_name` that is null
    // or valid for writes of `msg_namelen` octets.
    let copied = unsafe { copy_back_to_caller(fd, flags, message, &ours, attached.as_ref()) };
    if let Some(attached) = attached {
        attached.close();
    }
    copied?;
    Ok(received)
}

unsafe fn recvmmsg_ours(
    fd: c_int,
    kind: Kind,
    messages: *mut mmsghdr,
    count: c_uint,
    flags: c_int,
    timeout: *mut timespec,
) -> Result<c_int, Errno> {
    if count != 0 && messages.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    // SAFETY: The caller of `recvmmsg_ours` promises that `timeout` is null or
    // a `timespec`. `as_ref` checks for null, and we copy the value.
    let timeout_given = unsafe { timeout.as_ref() }.copied();
    let deadline =
        timeout_given.map(|timeout| deadline(timeout, clock::monotonic())).transpose()?;
    let saved_errno = Errno::last();
    let mut received = 0;
    for index in 0..(count as usize).min(memory::UIO_MAXIOV) {
        // SAFETY: The caller of `recvmmsg_ours` promises `count` valid
        // `mmsghdr` structures at `messages`, and `index` is less than `count`.
        let entry = unsafe { messages.add(index) };
        let flags = flags_of_next(flags, received);
        // SAFETY: `entry` is one of the caller's `mmsghdr` structures, and the
        // contract of `recvmmsg` makes its `msg_hdr` one that `recvmsg` takes.
        match unsafe { recvmsg_ours(fd, kind, &raw mut (*entry).msg_hdr, flags) } {
            // SAFETY: The caller of `recvmmsg_ours` promises that we may write
            // the `msg_len` of each of its structures.
            Ok(length) => unsafe { (*entry).msg_len = length as c_uint },
            Err(errno) if received == 0 => return Err(first_error(fd, errno)),
            Err(errno) => {
                keep_for_next_call(fd, errno);
                break;
            }
        }
        received += 1;
        // SAFETY: `deadline` came from `timeout`, which the caller of
        // `recvmmsg_ours` promises we may write when it is not null.
        if unsafe { time_is_up(timeout, deadline) } {
            break;
        }
    }
    saved_errno.set();
    Ok(received)
}

fn first_error(fd: c_int, errno: Errno) -> Errno {
    if !found_no_message(errno) {
        return errno;
    }
    service::pending_error(fd).unwrap_or(errno)
}

fn keep_for_next_call(fd: c_int, errno: Errno) {
    if kept_for_next_call(errno) {
        service::set_error(fd, errno);
    }
}

unsafe fn time_is_up(timeout: *mut timespec, deadline: Option<Monotonic>) -> bool {
    let Some(deadline) = deadline else { return false };
    let left = time_left(deadline, clock::monotonic());
    // SAFETY: There is a deadline, so `timeout` is not null, and the caller of
    // `time_is_up` promises that we may write it.
    unsafe {
        (*timeout).tv_sec = left.seconds as _;
        (*timeout).tv_nsec = left.nanoseconds as _;
    }
    left.is_none()
}

impl Receive {
    fn start(fd: c_int, flags: c_int) -> Self {
        Self { fd, flags, entered: clock::monotonic() }
    }

    fn complete(self, asked: usize, received: ssize_t) -> ssize_t {
        if !read_nothing(asked, received) {
            return received;
        }
        match owner::of(self.fd) {
            Owner::Kernel => received,
            Owner::Ours(name) => returned(self.empty_read(name.kind).map(|()| received)),
        }
    }

    fn complete_with_attached(self, received: ssize_t, attached: Descriptor) -> ssize_t {
        let address_file = match owner::of(self.fd) {
            Owner::Ours(name) => self.address_file(name.kind, attached),
            Owner::Kernel => Ok(attached),
        };
        returned(address_file.map(|file| {
            file.close();
            received
        }))
    }

    fn address_file(self, kind: Kind, file: Descriptor) -> Result<Descriptor, Errno> {
        match attached(kind, self.flags) {
            Attached::Address => return Ok(file),
            Attached::CallTaken => service::give_back(self.fd, &file),
            Attached::CallPeeked => {}
        }
        file.close();
        Err(Errno(libc::ENOTCONN))
    }

    unsafe fn empty_message(self, kind: Kind, ours: &msghdr) -> Result<(), Errno> {
        // SAFETY: The caller of `empty_message` promises that `msg_iov`
        // addresses `msg_iovlen` valid `iovec` structures, which is what
        // `requested_length` needs.
        if unsafe { requested_length(ours.msg_iov, ours.msg_iovlen) } == 0 {
            return Ok(());
        }
        self.empty_read(kind)
    }

    fn empty_read(self, kind: Kind) -> Result<(), Errno> {
        match empty(kind, self.flags) {
            Empty::Ask { peeked } => service::empty_read(self.fd, peeked, self.entered).map(|_| ()),
            Empty::Datagram => Ok(()),
        }
    }
}

unsafe fn requested_length(buffers: *const iovec, count: impl TryInto<usize>) -> usize {
    let Ok(count) = count.try_into() else { return 0 };
    // SAFETY: The caller of `requested_length` promises `count` valid `iovec`
    // structures at `buffers`.
    unsafe { memory::total_length(buffers, count) }
}

unsafe fn with_our_control(caller: *const msghdr, rights: &mut Rights) -> msghdr {
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut ours: msghdr = unsafe { mem::zeroed() };
    // SAFETY: The caller of `with_our_control` promises that `caller` points to
    // a `msghdr`. We read only two fields that the caller of `recvmsg` must
    // set, and make no reference to the structure, whose `msg_flags` need not
    // be initialized.
    unsafe {
        ours.msg_iov = (*caller).msg_iov;
        ours.msg_iovlen = (*caller).msg_iovlen;
    }
    rights.set_control_for_receiving(&mut ours);
    ours
}

unsafe fn copy_back_to_caller(
    fd: c_int,
    flags: c_int,
    caller: *mut msghdr,
    ours: &msghdr,
    attached: Option<&Descriptor>,
) -> Result<(), Errno> {
    // SAFETY: The caller of `copy_back_to_caller` promises that `caller` points
    // to a `msghdr` that we may write, and that `msg_name` is initialized.
    let name = unsafe {
        (*caller).msg_flags = flags_for_caller(ours.msg_flags, flags);
        (*caller).msg_controllen = 0;
        (*caller).msg_name
    };
    if name.is_null() {
        return Ok(());
    }
    let address = match attached {
        Some(file) => read_address(file)?,
        None => peer(fd),
    };
    // SAFETY: `name` is not null, so the caller of `copy_back_to_caller`
    // promises that it is valid for writes of `msg_namelen` octets. `address`
    // is an array of our own, so it does not overlap them.
    unsafe { copy_out(address.octets(), name, &raw mut (*caller).msg_namelen) }
}

struct Address {
    room: [u8; LONGEST_ADDRESS],
    length: usize,
}

impl Address {
    fn octets(&self) -> &[u8] {
        &self.room[..self.length]
    }
}

fn read_address(file: &Descriptor) -> Result<Address, Errno> {
    let mut room = [0; LONGEST_ADDRESS];
    let Ok(length) = usize::try_from(kernel::pread(file.raw(), &mut room, 0)) else {
        return Err(Errno::last());
    };
    Ok(Address { room, length })
}

fn peer(fd: c_int) -> Address {
    let mut room = [0; LONGEST_ADDRESS];
    let reply_data = iovec { iov_base: room.as_mut_ptr().cast(), iov_len: room.len() };
    // SAFETY: `reply_data` is `room`, with its own size. It is a local that
    // outlives the call.
    let length = match unsafe { service::call_into(fd, Head::get_peer_name(), &[], reply_data) } {
        Ok(answer) => answer.data_length.min(LONGEST_ADDRESS),
        Err(_) => 0,
    };
    Address { room, length }
}
