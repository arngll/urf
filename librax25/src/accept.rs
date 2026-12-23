// SPDX-License-Identifier: ISC

use std::mem;

use libc::{c_int, iovec, msghdr, sockaddr, socklen_t};
use rax25_wire::{Call, Kind, Reply};

use crate::errno::{Errno, returned};
use crate::kernel::{self, Descriptor};
use crate::owner::{self, Owner};
use crate::service::{self, Rights};
use crate::socket::{LONGEST_ADDRESS, copy_out};

const FLAGS: c_int = libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;

struct Accepted {
    socket: Descriptor,
    caller: Vec<u8>,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn accept(
    fd: c_int,
    address: *mut sockaddr,
    length: *mut socklen_t,
) -> c_int {
    // SAFETY: The caller of `accept` makes the same promises about `address`
    // and `length` as the caller of `accept4` does, and we pass both on
    // unchanged.
    unsafe { accept4(fd, address, length, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn accept4(
    fd: c_int,
    address: *mut sockaddr,
    length: *mut socklen_t,
    flags: c_int,
) -> c_int {
    match owner::of(fd) {
        // SAFETY: The caller of `accept4` must pass a null `address`, or one
        // that is valid for writes of `*length` octets. We pass both on
        // unchanged.
        Owner::Kernel => unsafe { kernel::accept4(fd, address, length, flags) },
        Owner::Ours(name) => {
            // SAFETY: `address` and `length` are the caller's arguments to
            // `accept4`, whose contract is the one `accept_ours` needs.
            returned(unsafe { accept_ours(fd, name.kind, address, length, flags) })
        }
    }
}

unsafe fn accept_ours(
    fd: c_int,
    kind: Kind,
    address: *mut sockaddr,
    length: *mut socklen_t,
    flags: c_int,
) -> Result<c_int, Errno> {
    if flags & !FLAGS != 0 {
        return Err(Errno(libc::EINVAL));
    }
    if kind != Kind::Seqpacket {
        return Err(Errno(libc::EOPNOTSUPP));
    }
    if !listens(fd)? {
        return Err(Errno(libc::EINVAL));
    }
    let accepted = next_call(fd, flags)?;
    if flags & libc::SOCK_NONBLOCK != 0
        && kernel::fcntl(accepted.socket.raw(), libc::F_SETFL, libc::O_NONBLOCK) < 0
    {
        return Err(Errno::last());
    }
    if !address.is_null() {
        // SAFETY: `address` is not null, so the contract of `accept4` makes
        // `length` valid for reads and writes, and `address` valid for writes
        // of `*length` octets. The data we copy is in a `Vec` of our own.
        unsafe { copy_out(&accepted.caller, address.cast(), length) }?;
    }
    Ok(accepted.socket.into_raw())
}

fn listens(fd: c_int) -> Result<bool, Errno> {
    let length = size_of::<c_int>() as u32;
    let acceptconn =
        Call::GetSockOpt { level: libc::SOL_SOCKET, name: libc::SO_ACCEPTCONN, length };
    match service::call(fd, acceptconn)? {
        Reply::Done { data, .. } => {
            let value = <[u8; 4]>::try_from(data.as_slice()).map_err(|_| Errno(libc::EPROTO))?;
            Ok(c_int::from_ne_bytes(value) != 0)
        }
        Reply::Failed { errno } => Err(Errno(errno)),
        Reply::Fill => Err(Errno(libc::EPROTO)),
    }
}

fn next_call(fd: c_int, flags: c_int) -> Result<Accepted, Errno> {
    let mut caller = vec![0; LONGEST_ADDRESS];
    let mut data = iovec { iov_base: caller.as_mut_ptr().cast(), iov_len: caller.len() };
    let mut rights = Rights::new();
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut message: msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &raw mut data;
    message.msg_iovlen = 1;
    rights.set_control_for_receiving(&mut message);
    let on_exec = if flags & libc::SOCK_CLOEXEC != 0 { libc::MSG_CMSG_CLOEXEC } else { 0 };
    // SAFETY: `message` describes `caller`, through `data`, with its own size,
    // and `rights`, with a length that is no greater than its size. All of them
    // are locals that outlive the call, and nothing else uses them during it.
    let received = unsafe { kernel::recvmsg(fd, &raw mut message, on_exec) };
    let Ok(received) = usize::try_from(received) else { return Err(Errno::last()) };
    let socket = rights.attached(&message).ok_or(Errno(libc::EPROTO))?;
    caller.truncate(received);
    Ok(Accepted { socket, caller })
}
