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

#[unsafe(no_mangle)]
pub unsafe extern "C" fn read(fd: c_int, buffer: *mut c_void, length: size_t) -> ssize_t {
    let receive = Receive::start(fd, 0);
    let received = unsafe { kernel::read(fd, buffer, length) };
    receive.result(length, received)
}

#[cfg(target_env = "gnu")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __read_chk(
    fd: c_int,
    buffer: *mut c_void,
    length: size_t,
    buffer_length: size_t,
) -> ssize_t {
    if length > buffer_length {
        unsafe { __chk_fail() }
    }
    unsafe { read(fd, buffer, length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn readv(fd: c_int, buffers: *const iovec, count: c_int) -> ssize_t {
    let receive = Receive::start(fd, 0);
    let received = unsafe { kernel::readv(fd, buffers, count) };
    if received != 0 {
        return received;
    }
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
    let mut message: msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &raw mut data;
    message.msg_iovlen = 1;
    rights.set_control(&mut message);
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
        unsafe { __chk_fail() }
    }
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
        Owner::Kernel => unsafe {
            kernel::recvfrom(fd, buffer, length, flags, address, address_length)
        },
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
        unsafe { __chk_fail() }
    }
    unsafe { recvfrom(fd, buffer, length, flags, address, address_length) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn recvmsg(fd: c_int, message: *mut msghdr, flags: c_int) -> ssize_t {
    match owner::of(fd) {
        Owner::Kernel => unsafe { kernel::recvmsg(fd, message, flags) },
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
        Owner::Kernel => unsafe { kernel::recvmmsg(fd, messages, count, flags, timeout) },
        Owner::Ours(name) => {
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
    let mut message: msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &raw mut data;
    message.msg_iovlen = 1;
    if !address.is_null() {
        let address_space = unsafe { address_length.as_ref() }.ok_or(Errno(libc::EFAULT))?;
        message.msg_name = address.cast();
        message.msg_namelen = *address_space;
    }
    let received = unsafe { recvmsg_ours(fd, kind, &raw mut message, flags) }?;
    if !address.is_null() {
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
    let caller = unsafe { message.as_mut() }.ok_or(Errno(libc::EFAULT))?;
    let mut rights = Rights::new();
    let mut ours = with_our_control(caller, &mut rights);
    let receive = Receive::start(fd, flags);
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
        unsafe { receive.empty_message(kind, &ours) }?;
    }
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
        if ours.msg_len == 0
            && let Err(errno) = unsafe { receive.empty_message(kind, &ours.msg_hdr) }
        {
            return if delivered == 0 { Err(errno) } else { Ok(delivered as c_int) };
        }
        caller.msg_len = ours.msg_len;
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
    let Ok(buffers) = (unsafe { memory::entries(buffers.cast_mut(), count) }) else { return 0 };
    buffers.iter().fold(0, |asked, buffer| asked.saturating_add(buffer.iov_len))
}

fn with_our_control(caller: &msghdr, rights: &mut Rights) -> msghdr {
    let mut ours: msghdr = unsafe { mem::zeroed() };
    ours.msg_iov = caller.msg_iov;
    ours.msg_iovlen = caller.msg_iovlen;
    rights.set_control(&mut ours);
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
