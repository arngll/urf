// SPDX-License-Identifier: ISC

use std::{ptr, slice};

use libc::{c_int, c_void, sockaddr, socklen_t};
use rax25_wire::option::{self, Access, Layer};
use rax25_wire::{Call, Reply, Request};

use crate::errno::{Errno, returned};
use crate::kernel;
use crate::owner::{self, Owner};
use crate::service::{self, Failure, OnExec, result};

const LONGEST_ADDRESS: usize = size_of::<libc::sockaddr_storage>();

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
        Owner::Kernel => unsafe { kernel::bind(fd, address, length) },
        Owner::Ours => returned(unsafe { bind_ours(fd, address, length) }),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn connect(fd: c_int, address: *const sockaddr, length: socklen_t) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => unsafe { kernel::connect(fd, address, length) },
        Owner::Ours => returned(unsafe { connect_ours(fd, address, length) }),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn listen(fd: c_int, backlog: c_int) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => kernel::listen(fd, backlog),
        Owner::Ours => returned(service::forward(fd, Call::Listen { backlog })),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getsockname(
    fd: c_int,
    address: *mut sockaddr,
    length: *mut socklen_t,
) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => unsafe { kernel::getsockname(fd, address, length) },
        Owner::Ours => returned(unsafe { copied(fd, Call::GetSockName, address.cast(), length) }),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getpeername(
    fd: c_int,
    address: *mut sockaddr,
    length: *mut socklen_t,
) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => unsafe { kernel::getpeername(fd, address, length) },
        Owner::Ours => returned(unsafe { copied(fd, Call::GetPeerName, address.cast(), length) }),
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
    match (option::layer(Access::Set, level, name), owner::of(fd)) {
        (Layer::Protocol, Owner::Ours) => {
            returned(unsafe { setsockopt_ours(fd, level, name, value, length) })
        }
        _ => unsafe { kernel::setsockopt(fd, level, name, value, length) },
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
    match (option::layer(Access::Get, level, name), owner::of(fd)) {
        (Layer::Protocol, Owner::Ours) => {
            returned(unsafe { getsockopt_ours(fd, level, name, value, length) })
        }
        _ => unsafe { kernel::getsockopt(fd, level, name, value, length) },
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shutdown(fd: c_int, how: c_int) -> c_int {
    match owner::of(fd) {
        Owner::Kernel => kernel::shutdown(fd, how),
        Owner::Ours => returned(service::forward(fd, Call::Shutdown { how })),
    }
}

fn socket_ours(domain: c_int, kind: c_int, protocol: c_int) -> Result<c_int, Errno> {
    let on_exec = if kind & libc::SOCK_CLOEXEC != 0 { OnExec::Close } else { OnExec::Keep };
    let request = Request::Socket { domain, kind, protocol };
    let answer = match service::ask(&request, None, on_exec) {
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
    let address = unsafe { address_octets(address, length) }?.to_vec();
    service::forward(fd, Call::Bind { address })
}

unsafe fn connect_ours(
    fd: c_int,
    address: *const sockaddr,
    length: socklen_t,
) -> Result<c_int, Errno> {
    let address = unsafe { address_octets(address, length) }?.to_vec();
    let flags = kernel::fcntl(fd, libc::F_GETFL, 0);
    if flags < 0 {
        return Err(Errno::last());
    }
    let nonblocking = flags & libc::O_NONBLOCK != 0;
    match service::call(fd, Call::Connect { nonblocking, address })? {
        Reply::Fill => service::forward(fd, Call::Filled { count: 0 }),
        reply => result(&reply),
    }
}

unsafe fn setsockopt_ours(
    fd: c_int,
    level: c_int,
    name: c_int,
    value: *const c_void,
    length: socklen_t,
) -> Result<c_int, Errno> {
    let value = unsafe { octets(value, length as usize) }?.to_vec();
    service::forward(fd, Call::SetSockOpt { level, name, value })
}

unsafe fn getsockopt_ours(
    fd: c_int,
    level: c_int,
    name: c_int,
    value: *mut c_void,
    length: *mut socklen_t,
) -> Result<c_int, Errno> {
    let Some(&room) = (unsafe { length.as_ref() }) else { return Err(Errno(libc::EFAULT)) };
    unsafe { copied(fd, Call::GetSockOpt { level, name, length: room }, value, length) }
}

unsafe fn copied(
    fd: c_int,
    call: Call,
    buffer: *mut c_void,
    length: *mut socklen_t,
) -> Result<c_int, Errno> {
    let reply = service::call(fd, call)?;
    if let Reply::Done { data, .. } = &reply {
        unsafe { copy_out(data, buffer, length) }?;
    }
    result(&reply)
}

unsafe fn copy_out(data: &[u8], buffer: *mut c_void, length: *mut socklen_t) -> Result<(), Errno> {
    let Some(length) = (unsafe { length.as_mut() }) else { return Err(Errno(libc::EFAULT)) };
    if c_int::try_from(*length).is_err() {
        return Err(Errno(libc::EINVAL));
    }
    let copied = data.len().min(*length as usize);
    if copied > 0 {
        if buffer.is_null() {
            return Err(Errno(libc::EFAULT));
        }
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), buffer.cast(), copied) };
    }
    *length = socklen_t::try_from(data.len()).map_err(|_| Errno(libc::EPROTO))?;
    Ok(())
}

unsafe fn address_octets<'a>(
    address: *const sockaddr,
    length: socklen_t,
) -> Result<&'a [u8], Errno> {
    let length = length as usize;
    if length > LONGEST_ADDRESS {
        return Err(Errno(libc::EINVAL));
    }
    unsafe { octets(address.cast(), length) }
}

unsafe fn octets<'a>(pointer: *const c_void, length: usize) -> Result<&'a [u8], Errno> {
    if length == 0 {
        return Ok(&[]);
    }
    if pointer.is_null() {
        return Err(Errno(libc::EFAULT));
    }
    Ok(unsafe { slice::from_raw_parts(pointer.cast(), length) })
}
