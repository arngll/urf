// SPDX-License-Identifier: ISC

use std::mem;

use libc::{
    c_int, c_uint, c_void, iovec, mmsghdr, msghdr, size_t, sockaddr, socklen_t, ssize_t, timespec,
};
use rax25_wire::{Call, Kind, Monotonic, Reply};

use crate::clock;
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
    receive.result(length, received)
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
    receive.result(asked, received)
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
        return receive.with_attached(received, &attached);
    }
    receive.result(length, received)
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
    let received = unsafe { recvmsg_ours(fd, kind, &raw mut message, flags) }?;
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
    // SAFETY: The caller of `recvmsg_ours` promises that `message` is null or a
    // valid `msghdr` that nothing else uses during the call. `as_mut` checks
    // for null.
    let caller = unsafe { message.as_mut() }.ok_or(Errno(libc::EFAULT))?;
    let mut rights = Rights::new();
    let mut ours = with_our_control(caller, &mut rights);
    let receive = Receive::start(fd, flags);
    // SAFETY: `ours` names the caller's data buffers, which the contract of
    // `recvmsg` makes valid for writes, and `rights`, with a length that is no
    // greater than its size. `ours` and `rights` are locals that outlive the
    // call.
    let received = unsafe { kernel::recvmsg(fd, &raw mut ours, flags | libc::MSG_CMSG_CLOEXEC) };
    if received < 0 {
        return Err(Errno::last());
    }
    let mut attached = rights.attached(&ours);
    if kind == Kind::Seqpacket
        && let Some(call) = attached.take()
    {
        receive.give_back(&call);
        return Err(Errno(libc::ENOTCONN));
    }
    if received == 0 {
        // SAFETY: `ours` has the caller's `msg_iov` and `msg_iovlen`, and the
        // kernel has just accepted them.
        unsafe { receive.empty_message(kind, &ours) }?;
    }
    // SAFETY: The caller of `recvmsg_ours` promises that `msg_name` is null or
    // valid for writes of `msg_namelen` octets, and `caller` is its `msghdr`.
    unsafe { copy_back_to_caller(fd, flags, caller, &ours, attached) }?;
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
    // SAFETY: The caller of `recvmmsg_ours` promises `count` valid `mmsghdr`
    // structures at `messages`, which nothing else uses during the call, and we
    // take no more than that.
    let callers = unsafe { memory::entries(messages, (count as usize).min(kernel::UIO_MAXIOV)) }?;
    let mut rights: Vec<Rights> = callers.iter().map(|_| Rights::new()).collect();
    let mut ours: Vec<mmsghdr> = callers
        .iter()
        .zip(&mut rights)
        .map(|(caller, rights)| mmsghdr {
            msg_hdr: with_our_control(&caller.msg_hdr, rights),
            msg_len: 0,
        })
        .collect();
    let count = ours.len() as c_uint;
    let receive = Receive::start(fd, flags);
    // SAFETY: `count` is the length of `ours`. Each entry names its caller's
    // data buffers, which the contract of `recvmmsg` makes valid for writes,
    // and its own element of `rights`, with a length that is no greater than
    // the element's size. `rights` does not move during the call. `timeout` is
    // the caller's and is null or valid.
    let received = unsafe {
        kernel::recvmmsg(fd, ours.as_mut_ptr(), count, flags | libc::MSG_CMSG_CLOEXEC, timeout)
    };
    let Ok(taken) = usize::try_from(received) else { return Err(Errno::last()) };
    let mut attached: Vec<Option<Descriptor>> = ours
        .iter()
        .zip(&rights)
        .take(taken)
        .map(|(ours, rights)| rights.attached(&ours.msg_hdr))
        .collect();
    let before_calls = match kind {
        Kind::Seqpacket => receive.give_back_calls(&mut attached),
        Kind::Dgram | Kind::Raw | Kind::Packet => None,
    };
    if before_calls == Some(0) {
        return Err(Errno(libc::ENOTCONN));
    }
    for (delivered, ((caller, ours), attached)) in
        callers.iter_mut().zip(&ours).zip(attached).enumerate()
    {
        // SAFETY: `ours` has the `msg_iov` and `msg_iovlen` of the caller's
        // message, and the kernel has just accepted them.
        if ours.msg_len == 0
            && let Err(errno) = unsafe { receive.empty_message(kind, &ours.msg_hdr) }
        {
            return if delivered == 0 { Err(errno) } else { Ok(delivered as c_int) };
        }
        caller.msg_len = ours.msg_len;
        // SAFETY: The caller of `recvmmsg_ours` promises that each `msg_name`
        // is null or valid for writes of its `msg_namelen` octets, and `caller`
        // is one of its structures.
        unsafe { copy_back_to_caller(fd, flags, &mut caller.msg_hdr, &ours.msg_hdr, attached) }?;
    }
    Ok(before_calls.map_or(received, |delivered| delivered as c_int))
}

impl Receive {
    fn start(fd: c_int, flags: c_int) -> Self {
        Self { fd, flags, entered: clock::monotonic() }
    }

    fn result(self, asked: usize, received: ssize_t) -> ssize_t {
        if received != 0 || asked == 0 {
            return received;
        }
        match owner::of(self.fd) {
            Owner::Kernel => received,
            Owner::Ours(name) => returned(self.empty_read(name.kind).map(|()| received)),
        }
    }

    fn with_attached(self, received: ssize_t, attached: &Descriptor) -> ssize_t {
        match owner::of(self.fd) {
            Owner::Ours(name) if name.kind == Kind::Seqpacket => {
                self.give_back(attached);
                returned(Err(Errno(libc::ENOTCONN)))
            }
            Owner::Ours(_) | Owner::Kernel => received,
        }
    }

    fn give_back(self, call: &Descriptor) {
        if self.flags & libc::MSG_PEEK == 0 {
            service::give_back(self.fd, call);
        }
    }

    fn give_back_calls(self, attached: &mut Vec<Option<Descriptor>>) -> Option<usize> {
        let first = attached.iter().position(Option::is_some)?;
        for call in attached.drain(first..).flatten() {
            self.give_back(&call);
        }
        Some(first)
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
        let peeked = self.flags & libc::MSG_PEEK != 0;
        match kind {
            Kind::Seqpacket => service::empty_read(self.fd, peeked, self.entered).map(|_| ()),
            Kind::Dgram | Kind::Raw | Kind::Packet => Ok(()),
        }
    }
}

unsafe fn requested_length(buffers: *const iovec, count: impl TryInto<usize>) -> usize {
    let Ok(count) = count.try_into() else { return 0 };
    // SAFETY: The caller of `requested_length` promises `count` valid `iovec`
    // structures at `buffers`. `entries` also needs that nothing else uses them
    // meanwhile. We only read them, but the contract of the receiving functions
    // does not stop another thread from reading the same array, so that much we
    // assume.
    let Ok(buffers) = (unsafe { memory::entries(buffers.cast_mut(), count) }) else { return 0 };
    buffers.iter().fold(0, |asked, buffer| asked.saturating_add(buffer.iov_len))
}

fn with_our_control(caller: &msghdr, rights: &mut Rights) -> msghdr {
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut ours: msghdr = unsafe { mem::zeroed() };
    ours.msg_iov = caller.msg_iov;
    ours.msg_iovlen = caller.msg_iovlen;
    rights.set_control_for_receiving(&mut ours);
    ours
}

unsafe fn copy_back_to_caller(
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
    // SAFETY: `msg_name` is not null, as we checked above, so the caller of
    // `copy_back_to_caller` promises that it is valid for writes of
    // `msg_namelen` octets. `address` is a `Vec` of our own, so it does not
    // overlap them.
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
