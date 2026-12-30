// SPDX-License-Identifier: ISC

use libc::{c_int, c_void, iovec, sockaddr, socklen_t};
use rax25_wire::option::{self, Access, Answerer};
use rax25_wire::{Head, ReplyHead};

use super::{
    AfterWaiting, LONGEST_ADDRESS, Unsent, after_placing, after_waiting, copied_length,
    given_address, given_option, not_made, on_exec, room, unsent,
};
use crate::descriptor::Descriptor;
use crate::errno::{Errno, returned};
use crate::owner::{self, Owner};
use crate::signal::Blocked;
use crate::{kernel, memory, service};

const FILLER: [u8; 1] = [0];
const FILLING: c_int = libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn socket(domain: c_int, kind: c_int, protocol: c_int) -> c_int {
    match rax25_wire::owner(domain, kind, protocol) {
        rax25_wire::Owner::Kernel => kernel::socket(domain, kind, protocol),
        rax25_wire::Owner::Ours { .. } => returned(socket_ours(domain, kind, protocol)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn bind(fd: c_int, address: *const sockaddr, length: socklen_t) -> c_int {
    match owner::of(fd) {
        // SAFETY: The caller of `bind` must pass an `address` that is valid for
        // reads of `length` octets, and we pass both on unchanged.
        Owner::Kernel => unsafe { kernel::bind(fd, address, length) },
        Owner::Ours(_) => returned(bind_ours(fd, address, length)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn connect(
    fd: c_int,
    address: *const sockaddr,
    length: socklen_t,
) -> c_int {
    match owner::of(fd) {
        // SAFETY: The caller of `connect` must pass an `address` that is valid
        // for reads of `length` octets, and we pass both on unchanged.
        Owner::Kernel => unsafe { kernel::connect(fd, address, length) },
        Owner::Ours(_) => returned(connect_ours(fd, address, length)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn listen(fd: c_int, backlog: c_int) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => kernel::listen(fd, backlog),
        Owner::Ours(_) => returned(service::forward(fd, Head::listen(backlog), &[])),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getsockname(
    fd: c_int,
    address: *mut sockaddr,
    length: *mut socklen_t,
) -> c_int {
    match owner::of(fd) {
        // SAFETY: The caller of `getsockname` must pass a `length` that points
        // to the number of octets `address` is valid for, and we pass both on
        // unchanged.
        Owner::Kernel => unsafe { kernel::getsockname(fd, address, length) },
        Owner::Ours(_) => {
            // SAFETY: The caller of `getsockname` must pass a `length` that
            // points to the number of octets `address` is valid for, which is
            // what `forward_copying_out` needs.
            returned(unsafe {
                forward_copying_out(fd, Head::get_sock_name(), address.cast(), length)
            })
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getpeername(
    fd: c_int,
    address: *mut sockaddr,
    length: *mut socklen_t,
) -> c_int {
    match owner::of(fd) {
        // SAFETY: The caller of `getpeername` must pass a `length` that points
        // to the number of octets `address` is valid for, and we pass both on
        // unchanged.
        Owner::Kernel => unsafe { kernel::getpeername(fd, address, length) },
        Owner::Ours(_) => {
            // SAFETY: The caller of `getpeername` must pass a `length` that
            // points to the number of octets `address` is valid for, which is
            // what `forward_copying_out` needs.
            returned(unsafe {
                forward_copying_out(fd, Head::get_peer_name(), address.cast(), length)
            })
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setsockopt(
    fd: c_int,
    level: c_int,
    name: c_int,
    value: *const c_void,
    length: socklen_t,
) -> c_int {
    if option::answerer(Access::Set, level, name) == Answerer::Pair {
        // SAFETY: The caller of `setsockopt` must pass a `value` that is valid
        // for reads of `length` octets, and we pass both on unchanged.
        return unsafe { kernel::setsockopt(fd, level, name, value, length) };
    }
    match owner::of(fd) {
        // SAFETY: The caller of `setsockopt` must pass a `value` that is valid
        // for reads of `length` octets, and we pass both on unchanged.
        Owner::Kernel => unsafe { kernel::setsockopt(fd, level, name, value, length) },
        Owner::Ours(_) => returned(setsockopt_ours(fd, level, name, value, length)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getsockopt(
    fd: c_int,
    level: c_int,
    name: c_int,
    value: *mut c_void,
    length: *mut socklen_t,
) -> c_int {
    if option::answerer(Access::Get, level, name) == Answerer::Pair {
        // SAFETY: The caller of `getsockopt` must pass a `length` that points
        // to the number of octets `value` is valid for, and we pass both on
        // unchanged.
        return unsafe { kernel::getsockopt(fd, level, name, value, length) };
    }
    match owner::of(fd) {
        // SAFETY: The caller of `getsockopt` must pass a `length` that points
        // to the number of octets `value` is valid for, and we pass both on
        // unchanged.
        Owner::Kernel => unsafe { kernel::getsockopt(fd, level, name, value, length) },
        // SAFETY: The caller of `getsockopt` must pass a `length` that points
        // to the number of octets `value` is valid for, which is what
        // `getsockopt_ours` needs.
        Owner::Ours(_) => returned(unsafe { getsockopt_ours(fd, level, name, value, length) }),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shutdown(fd: c_int, how: c_int) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => kernel::shutdown(fd, how),
        Owner::Ours(_) => returned(service::forward(fd, Head::shutdown(how), &[])),
    }
}

fn socket_ours(domain: c_int, kind: c_int, protocol: c_int) -> Result<c_int, Errno> {
    let head = Head::socket(domain, kind, protocol);
    // SAFETY: `memory::NONE` has no octets, so nothing is written to it.
    let asked = unsafe { service::ask(head, &[], memory::NONE, on_exec(kind)) };
    let socket = asked.map_err(not_made)?.descriptor()?;
    if kind & libc::SOCK_NONBLOCK != 0
        && kernel::set_status_flags(socket.raw(), libc::O_NONBLOCK) < 0
    {
        let errno = Errno::last();
        socket.close();
        return Err(errno);
    }
    Ok(socket.into_raw())
}

fn bind_ours(fd: c_int, address: *const sockaddr, length: socklen_t) -> Result<c_int, Errno> {
    service::forward(fd, Head::bind(), &[given_address(address.cast(), length)?])
}

fn connect_ours(fd: c_int, address: *const sockaddr, length: socklen_t) -> Result<c_int, Errno> {
    let address = given_address(address.cast(), length)?;
    let flags = kernel::status_flags(fd);
    if flags < 0 {
        return Err(Errno::last());
    }
    if flags & libc::O_NONBLOCK != 0 {
        return connect_nonblocking(fd, address);
    }
    let blocked = Blocked::all()?;
    let connected = connect_blocking(fd, address, &blocked);
    blocked.release();
    connected
}

fn connect_nonblocking(fd: c_int, address: iovec) -> Result<c_int, Errno> {
    let answer = service::call_restarting(fd, Head::connect(true), &[address])?;
    if answer.reply != ReplyHead::Fill {
        return answer.result();
    }
    let count = fill(fd)?;
    service::call_restarting(fd, Head::filled(count), &[])?.result()
}

fn connect_blocking(fd: c_int, address: iovec, blocked: &Blocked) -> Result<c_int, Errno> {
    let waited = service::call_until_signaled(fd, Head::connect(false), &[address], blocked)?;
    let handler = match after_waiting(&waited) {
        AfterWaiting::Return(result) => return result,
        AfterWaiting::Fill(handler) => handler,
    };
    let count = fill(fd)?;
    let placing = service::call_with_signals_blocked(fd, Head::filled(count))?;
    after_placing(handler, &placing)
}

fn fill(fd: c_int) -> Result<u32, Errno> {
    let saved_errno = Errno::last();
    let mut count = 0;
    loop {
        if kernel::send(fd, &FILLER, FILLING) >= 0 {
            count += 1;
            continue;
        }
        match unsent(Errno::last()) {
            Unsent::Full => break,
            Unsent::Interrupted => {}
            Unsent::Failed(errno) => return Err(errno),
        }
    }
    saved_errno.set();
    Ok(count)
}

fn setsockopt_ours(
    fd: c_int,
    level: c_int,
    name: c_int,
    value: *const c_void,
    length: socklen_t,
) -> Result<c_int, Errno> {
    let value = given_option(value, length)?;
    service::forward(fd, Head::set_sock_opt(level, name), &[value])
}

unsafe fn getsockopt_ours(
    fd: c_int,
    level: c_int,
    name: c_int,
    value: *mut c_void,
    length: *mut socklen_t,
) -> Result<c_int, Errno> {
    // SAFETY: The caller of `getsockopt_ours` promises that `length` is null or
    // points to a `socklen_t`. `as_ref` checks for null, and we copy the value
    // at once.
    let Some(&option_length) = (unsafe { length.as_ref() }) else {
        return Err(Errno(libc::EFAULT));
    };
    let head = Head::get_sock_opt(level, name, option_length);
    // SAFETY: The caller of `getsockopt_ours` promises that `value` is valid
    // for writes of the number of octets `length` points to, and we pass both
    // on unchanged.
    unsafe { forward_copying_out(fd, head, value, length) }
}

unsafe fn forward_copying_out(
    fd: c_int,
    head: Head,
    buffer: *mut c_void,
    length: *mut socklen_t,
) -> Result<c_int, Errno> {
    // SAFETY: The caller of `forward_copying_out` promises that `length` is
    // null or points to a `socklen_t`. `as_ref` checks for null, and we copy
    // the value at once.
    let room = room(unsafe { length.as_ref() }.copied());
    let reply_data = iovec { iov_base: buffer, iov_len: room.unwrap_or(0) };
    // SAFETY: `room` is an error, and we write nothing, or is no greater than
    // the number `length` points to, and the caller of `forward_copying_out`
    // promises that `buffer` is valid for writes of that many octets.
    let answer = unsafe { service::call_into(fd, head, &[], reply_data) }?;
    let result = answer.result()?;
    room?;
    // SAFETY: `room` is not an error, so `length` is not null, and the caller
    // of `forward_copying_out` promises that we may write the `socklen_t` it
    // points to.
    unsafe { *length = answer.data_length as socklen_t };
    Ok(result)
}

pub(crate) unsafe fn copy_out(
    data: &[u8],
    buffer: *mut c_void,
    length: *mut socklen_t,
) -> Result<(), Errno> {
    // SAFETY: The caller of `copy_out` promises that `length` is null or points
    // to a `socklen_t` that we may write and that nothing else uses meanwhile.
    // `as_mut` checks for null.
    let Some(length) = (unsafe { length.as_mut() }) else { return Err(Errno(libc::EFAULT)) };
    let copied = copied_length(data.len(), *length)?;
    // SAFETY: `copied` is no greater than `*length`, and the caller of
    // `copy_out` promises that `buffer` is valid for writes of that many octets
    // and does not overlap `data`.
    unsafe { memory::write(&data[..copied], buffer) }?;
    *length = socklen_t::try_from(data.len()).map_err(|_| Errno(libc::EPROTO))?;
    Ok(())
}

pub(crate) struct Address {
    pub(crate) room: [u8; LONGEST_ADDRESS],
    pub(crate) length: usize,
}

impl Address {
    pub(crate) fn octets(&self) -> &[u8] {
        &self.room[..self.length]
    }
}

pub(crate) fn read_address(file: &Descriptor) -> Result<Address, Errno> {
    let mut room = [0; LONGEST_ADDRESS];
    let Ok(length) = usize::try_from(kernel::pread(file.raw(), &mut room, 0)) else {
        return Err(Errno::last());
    };
    Ok(Address { room, length })
}
