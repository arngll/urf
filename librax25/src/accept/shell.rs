// SPDX-License-Identifier: ISC

use std::mem;

use libc::{c_int, iovec, msghdr, sockaddr, socklen_t};
use rax25_wire::{Head, Kind};

use super::{check_flags_and_kind, check_listening, receive_flags};
use crate::descriptor::Descriptor;
use crate::errno::{Errno, returned};
use crate::kernel;
use crate::owner::{self, Owner};
use crate::service::{self, Rights};
use crate::socket::{copy_out, read_address};

const OCTETS_BEFORE_A_CALL: usize = 64;

struct Accepted {
    socket: Descriptor,
    caller: Option<Descriptor>,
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
    check_flags_and_kind(flags, kind)?;
    ask_whether_listening(fd)?;
    let accepted = next_call(fd, flags)?;
    // SAFETY: `address` and `length` are what the caller of `accept_ours`
    // passed, and `hand_over` needs the same of them.
    let handed_over = unsafe { hand_over(&accepted, address, length, flags) };
    if let Some(caller) = accepted.caller {
        caller.close();
    }
    if let Err(errno) = handed_over {
        accepted.socket.close();
        return Err(errno);
    }
    Ok(accepted.socket.into_raw())
}

unsafe fn hand_over(
    accepted: &Accepted,
    address: *mut sockaddr,
    length: *mut socklen_t,
    flags: c_int,
) -> Result<(), Errno> {
    if flags & libc::SOCK_NONBLOCK != 0
        && kernel::set_status_flags(accepted.socket.raw(), libc::O_NONBLOCK) < 0
    {
        return Err(Errno::last());
    }
    if address.is_null() {
        return Ok(());
    }
    let caller = accepted.caller.as_ref().ok_or(Errno(libc::EMFILE))?;
    let caller = read_address(caller)?;
    // SAFETY: `address` is not null, so the contract of `accept4` makes
    // `length` valid for reads and writes, and `address` valid for writes of
    // `*length` octets. The data we copy is in an array of our own.
    unsafe { copy_out(caller.octets(), address.cast(), length) }
}

fn ask_whether_listening(fd: c_int) -> Result<(), Errno> {
    let mut accepts: c_int = 0;
    let length = size_of::<c_int>();
    let head = Head::get_sock_opt(libc::SOL_SOCKET, libc::SO_ACCEPTCONN, length as u32);
    let value = iovec { iov_base: (&raw mut accepts).cast(), iov_len: length };
    // SAFETY: `value` is `accepts`, with its own size. It is a local that
    // outlives the call.
    let answer = unsafe { service::call_into(fd, head, &[], value) }?;
    check_listening(&answer, accepts)
}

fn next_call(fd: c_int, flags: c_int) -> Result<Accepted, Errno> {
    let mut octets = [0u8; OCTETS_BEFORE_A_CALL];
    let mut data = iovec { iov_base: octets.as_mut_ptr().cast(), iov_len: octets.len() };
    let mut rights = Rights::<2>::new();
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut message: msghdr = unsafe { mem::zeroed() };
    message.msg_iov = &raw mut data;
    message.msg_iovlen = 1;
    rights.set_control_for_receiving(&mut message);
    // SAFETY: `message` describes `octets`, through `data`, with its own size,
    // and `rights`, with a length that is no greater than its size. All of them
    // are locals that outlive the call, and nothing else uses them during it.
    if unsafe { kernel::recvmsg(fd, &raw mut message, receive_flags(flags)) } < 0 {
        return Err(Errno::last());
    }
    let [socket, caller] = rights.descriptors();
    Ok(Accepted { socket: socket.ok_or(Errno(libc::EPROTO))?, caller })
}
