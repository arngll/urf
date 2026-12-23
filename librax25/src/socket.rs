// SPDX-License-Identifier: ISC

use libc::{c_int, c_void, sockaddr, socklen_t};
use rax25_wire::option::{self, Access, Answerer};
use rax25_wire::{Call, Reply, Request};

use crate::errno::{Errno, returned};
use crate::kernel;
use crate::memory;
use crate::owner::{self, Owner};
use crate::service::{self, Failure, OnExec, result};
use crate::signal::{Blocked, Handler};

pub(crate) const LONGEST_ADDRESS: usize = size_of::<libc::sockaddr_storage>();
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
        // SAFETY: The caller of `bind` must pass an `address` that is valid for
        // reads of `length` octets, which is what `bind_ours` needs.
        Owner::Ours(_) => returned(unsafe { bind_ours(fd, address, length) }),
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
        // SAFETY: The caller of `connect` must pass an `address` that is valid
        // for reads of `length` octets, which is what `connect_ours` needs.
        Owner::Ours(_) => returned(unsafe { connect_ours(fd, address, length) }),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn listen(fd: c_int, backlog: c_int) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => kernel::listen(fd, backlog),
        Owner::Ours(_) => returned(service::forward(fd, Call::Listen { backlog })),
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
            returned(unsafe { forward_copying_out(fd, Call::GetSockName, address.cast(), length) })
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
            returned(unsafe { forward_copying_out(fd, Call::GetPeerName, address.cast(), length) })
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
        // SAFETY: The caller of `setsockopt` must pass a `value` that is valid
        // for reads of `length` octets, which is what `setsockopt_ours` needs.
        Owner::Ours(_) => returned(unsafe { setsockopt_ours(fd, level, name, value, length) }),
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
        Owner::Ours(_) => returned(service::forward(fd, Call::Shutdown { how })),
    }
}

fn socket_ours(domain: c_int, kind: c_int, protocol: c_int) -> Result<c_int, Errno> {
    let on_exec = if kind & libc::SOCK_CLOEXEC != 0 { OnExec::Close } else { OnExec::Keep };
    let request = Request::Socket { domain, kind, protocol };
    let answer = match service::ask(&request, on_exec) {
        Ok(answer) => answer,
        Err(Failure::Absent) => return Err(Errno(libc::EAFNOSUPPORT)),
        Err(Failure::Errno(errno)) => return Err(errno),
    };
    let socket = match (answer.reply, answer.attached) {
        (Reply::Done { .. }, Some(socket)) => socket,
        (Reply::Done { .. }, None) => return Err(Errno(libc::EMFILE)),
        (reply, _) => return result(&reply),
    };
    if kind & libc::SOCK_NONBLOCK != 0
        && kernel::fcntl(socket.raw(), libc::F_SETFL, libc::O_NONBLOCK) < 0
    {
        return Err(Errno::last());
    }
    Ok(socket.into_raw())
}

unsafe fn bind_ours(
    fd: c_int,
    address: *const sockaddr,
    length: socklen_t,
) -> Result<c_int, Errno> {
    // SAFETY: The caller of `bind_ours` promises that `address` is valid for
    // reads of `length` octets. We copy them at once and do not keep the slice.
    let address = unsafe { address_octets(address, length) }?.to_vec();
    service::forward(fd, Call::Bind { address })
}

unsafe fn connect_ours(
    fd: c_int,
    address: *const sockaddr,
    length: socklen_t,
) -> Result<c_int, Errno> {
    // SAFETY: The caller of `connect_ours` promises that `address` is valid for
    // reads of `length` octets. We copy them at once and do not keep the slice.
    let address = unsafe { address_octets(address, length) }?.to_vec();
    let flags = kernel::fcntl(fd, libc::F_GETFL, 0);
    if flags < 0 {
        return Err(Errno::last());
    }
    if flags & libc::O_NONBLOCK != 0 {
        return connect_nonblocking(fd, address);
    }
    connect_blocking(fd, address)
}

fn connect_nonblocking(fd: c_int, address: Vec<u8>) -> Result<c_int, Errno> {
    match service::call_restarting(fd, Call::Connect { nonblocking: true, address })? {
        Reply::Fill => {
            let count = fill(fd)?;
            result(&service::call_restarting(fd, Call::Filled { count })?)
        }
        reply => result(&reply),
    }
}

fn connect_blocking(fd: c_int, address: Vec<u8>) -> Result<c_int, Errno> {
    let blocked = Blocked::all()?;
    let call = Call::Connect { nonblocking: false, address };
    let waited = service::call_until_signaled(fd, call, &blocked)?;
    let (Reply::Fill, Some(handler)) = (&waited.reply, waited.interrupted_by) else {
        return result(&waited.reply);
    };
    let count = fill(fd)?;
    let placing = service::call_with_signals_blocked(fd, Call::Filled { count })?;
    match handler {
        Handler::Restarting => result(&placing),
        Handler::Interrupting => Err(Errno(libc::EINTR)),
    }
}

fn fill(fd: c_int) -> Result<u32, Errno> {
    let saved_errno = Errno::last();
    let mut count = 0;
    loop {
        if kernel::send(fd, &FILLER, FILLING) >= 0 {
            count += 1;
            continue;
        }
        match Errno::last() {
            Errno(libc::EAGAIN) => break,
            Errno(libc::EINTR) => {}
            errno => return Err(errno),
        }
    }
    saved_errno.set();
    Ok(count)
}

unsafe fn setsockopt_ours(
    fd: c_int,
    level: c_int,
    name: c_int,
    value: *const c_void,
    length: socklen_t,
) -> Result<c_int, Errno> {
    // SAFETY: The caller of `setsockopt_ours` promises that `value` is valid
    // for reads of `length` octets. We copy them at once and do not keep the
    // slice.
    let value = unsafe { memory::octets(value, length as usize) }?.to_vec();
    service::forward(fd, Call::SetSockOpt { level, name, value })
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
    // SAFETY: The caller of `getsockopt_ours` promises that `value` is valid
    // for writes of the number of octets `length` points to, and we pass both
    // on unchanged.
    unsafe {
        forward_copying_out(
            fd,
            Call::GetSockOpt { level, name, length: option_length },
            value,
            length,
        )
    }
}

unsafe fn forward_copying_out(
    fd: c_int,
    call: Call,
    buffer: *mut c_void,
    length: *mut socklen_t,
) -> Result<c_int, Errno> {
    let reply = service::call(fd, call)?;
    if let Reply::Done { data, .. } = &reply {
        // SAFETY: The caller of `forward_copying_out` promises that `buffer` is
        // valid for writes of the number of octets `length` points to, which is
        // what `copy_out` needs.
        unsafe { copy_out(data, buffer, length) }?;
    }
    result(&reply)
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
    if c_int::try_from(*length).is_err() {
        return Err(Errno(libc::EINVAL));
    }
    let copied = data.len().min(*length as usize);
    // SAFETY: `copied` is no greater than `*length`, and the caller of
    // `copy_out` promises that `buffer` is valid for writes of that many octets
    // and does not overlap `data`.
    unsafe { memory::write(&data[..copied], buffer) }?;
    *length = socklen_t::try_from(data.len()).map_err(|_| Errno(libc::EPROTO))?;
    Ok(())
}

pub(crate) unsafe fn address_octets<'a>(
    address: *const sockaddr,
    length: socklen_t,
) -> Result<&'a [u8], Errno> {
    let length = length as usize;
    if length > LONGEST_ADDRESS {
        return Err(Errno(libc::EINVAL));
    }
    // SAFETY: The caller of `address_octets` promises that `address` is valid
    // for reads of `length` octets, for as long as it uses the slice we return.
    unsafe { memory::octets(address.cast(), length) }
}
