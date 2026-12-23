// SPDX-License-Identifier: ISC

use std::mem;

use libc::{c_int, c_uint, c_ulong, c_void, ifreq, msghdr};
use rax25_wire::ioctl::{self, INTERFACE, Shape, TIOCINQ, TIOCOUTQ};
use rax25_wire::{Call, Family, Reply, Request};

use crate::errno::{Errno, preserving_errno, returned};
use crate::kernel;
use crate::memory;
use crate::owner::{self, Owner};
use crate::service::{self, OnExec, Rights, result};

const FAMILIES: [Family; 4] = [Family::Ax25, Family::Netrom, Family::Rose, Family::Packet];
const PEEKING: c_int =
    libc::MSG_PEEK | libc::MSG_TRUNC | libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC;

enum Target {
    Kernel,
    Interface,
    NextFrameLength,
    SendBufferSpace,
    Ours(Shape),
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ioctl(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    let request = c_ulong::from(request as c_uint);
    match target(fd, request) {
        // SAFETY: The caller of `ioctl` must pass the argument that `request`
        // takes, and we pass it on unchanged. If the request takes none, the
        // kernel does not use `argument`.
        Target::Kernel => unsafe { kernel::ioctl(fd, request, argument) },
        // SAFETY: `target` found that `request` takes an `ifreq` on this
        // socket, so the caller of `ioctl` must have passed a pointer to one
        // that we may read and write.
        Target::Interface => unsafe { interface(fd, request, argument) },
        // SAFETY: `request` is `TIOCINQ`, for which the caller of `ioctl` must
        // pass a pointer to an `int` that we may write.
        Target::NextFrameLength => returned(unsafe { next_frame_length(fd, argument) }),
        // SAFETY: `request` is `TIOCOUTQ`, for which the caller of `ioctl` must
        // pass a pointer to an `int` that we may write.
        Target::SendBufferSpace => returned(unsafe { send_buffer_space(fd, argument) }),
        // SAFETY: `shape` is the size of what `request` reads and writes on a
        // socket of this family, so the caller of `ioctl` must have passed an
        // argument that is valid for that many octets.
        Target::Ours(shape) => returned(unsafe { ioctl_ours(fd, request, shape, argument) }),
    }
}

pub(crate) unsafe fn interface(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    let saved_errno = Errno::last();
    let answer = if ioctl::changes_interface(request) {
        // SAFETY: `argument` is what the caller of `interface` passed for
        // `request`, and `kernel_change` needs the `ifreq` that `interface`
        // needs.
        unsafe { kernel_change(fd, request, argument) }
    } else {
        // SAFETY: `argument` is what the caller of `interface` passed for
        // `request`, and we pass both on unchanged.
        unsafe { kernel::ioctl(fd, request, argument) }
    };
    if answer >= 0 || Errno::last() != Errno(libc::ENODEV) {
        return answer;
    }
    // SAFETY: The caller of `interface` promises that `argument` addresses an
    // `ifreq` that we may read and write, and the kernel is done with it.
    let asked = unsafe { interface_ours(request, argument) };
    saved_errno.set();
    returned(asked)
}

unsafe fn kernel_change(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    // SAFETY: The caller of `kernel_change` promises that `argument` addresses
    // an `ifreq`, and `INTERFACE.copied_in` is the size of one.
    let given = match unsafe { memory::octets(argument, INTERFACE.copied_in) } {
        Ok(given) => given,
        Err(errno) => return returned(Err(errno)),
    };
    let mut named = [0u8; size_of::<ifreq>()];
    named[..libc::IFNAMSIZ].copy_from_slice(&given[..libc::IFNAMSIZ]);
    // SAFETY: `named` is as long as an `ifreq`, which is what `SIOCGIFINDEX`
    // reads and writes, and it is a local that nothing else uses.
    if unsafe { kernel::ioctl(fd, libc::SIOCGIFINDEX, named.as_mut_ptr().cast()) } < 0 {
        return -1;
    }
    // SAFETY: `argument` is what the caller of `kernel_change` passed for
    // `request`, and we pass both on unchanged.
    unsafe { kernel::ioctl(fd, request, argument) }
}

fn target(fd: c_int, request: c_ulong) -> Target {
    if takes_ifreq(fd, request) {
        return Target::Interface;
    }
    let shaped = FAMILIES.iter().any(|&family| ioctl::socket(family, request).is_some());
    if !shaped && request != TIOCINQ && request != TIOCOUTQ {
        return Target::Kernel;
    }
    match owner::of(fd) {
        Owner::Ours(_) if request == TIOCINQ => Target::NextFrameLength,
        Owner::Ours(name) if name.family != Family::Packet && request == TIOCOUTQ => {
            Target::SendBufferSpace
        }
        Owner::Ours(name) => {
            ioctl::socket(name.family, request).map_or(Target::Kernel, Target::Ours)
        }
        Owner::Kernel => Target::Kernel,
    }
}

fn takes_ifreq(fd: c_int, request: c_ulong) -> bool {
    match request {
        libc::SIOCSIFADDR => {
            preserving_errno(|| integer_option(fd, libc::SO_DOMAIN)) == Ok(libc::AF_INET)
        }
        _ => ioctl::interface(request).is_some(),
    }
}

fn integer_option(fd: c_int, name: c_int) -> Result<c_int, Errno> {
    let mut value: c_int = 0;
    let mut length = size_of::<c_int>() as libc::socklen_t;
    // SAFETY: `value` and `length` are locals that outlive the call, and
    // `length` holds the size of `value`.
    let read = unsafe {
        kernel::getsockopt(fd, libc::SOL_SOCKET, name, (&raw mut value).cast(), &raw mut length)
    };
    if read < 0 { Err(Errno::last()) } else { Ok(value) }
}

unsafe fn next_frame_length(fd: c_int, argument: *mut c_void) -> Result<c_int, Errno> {
    let saved_errno = Errno::last();
    let mut rights = Rights::new();
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut message: msghdr = unsafe { mem::zeroed() };
    rights.set_control_for_receiving(&mut message);
    // SAFETY: `message` has no data buffers, and its control buffer is
    // `rights`, with a length that is no greater than the size of `rights`.
    // Both are locals that outlive the call.
    let length = unsafe { kernel::recvmsg(fd, &raw mut message, PEEKING) };
    drop(rights.attached(&message));
    if length < 0 && Errno::last() != Errno(libc::EAGAIN) {
        return Err(Errno::last());
    }
    saved_errno.set();
    let frame_length = length.max(0) as c_int;
    // SAFETY: The caller of `next_frame_length` promises that `argument` is
    // valid for writes of a `c_int`, and that is how many octets we write.
    unsafe { memory::write(&frame_length.to_ne_bytes(), argument) }?;
    Ok(0)
}

unsafe fn send_buffer_space(fd: c_int, argument: *mut c_void) -> Result<c_int, Errno> {
    let send_buffer = integer_option(fd, libc::SO_SNDBUF)?;
    let mut unsent: c_int = 0;
    // SAFETY: `TIOCOUTQ` writes one `int`, and `unsent` is a local `c_int`.
    if unsafe { kernel::ioctl(fd, TIOCOUTQ as c_ulong, (&raw mut unsent).cast()) } < 0 {
        return Err(Errno::last());
    }
    let space = (send_buffer - unsent).max(0);
    // SAFETY: The caller of `send_buffer_space` promises that `argument` is
    // valid for writes of a `c_int`, and that is how many octets we write.
    unsafe { memory::write(&space.to_ne_bytes(), argument) }?;
    Ok(0)
}

unsafe fn interface_ours(request: c_ulong, argument: *mut c_void) -> Result<c_int, Errno> {
    // SAFETY: The caller of `interface_ours` promises that `argument` addresses
    // an `ifreq`, and `INTERFACE.copied_in` is the size of one. We copy it at
    // once and do not keep the slice.
    let taken = unsafe { memory::octets(argument, INTERFACE.copied_in) }?.to_vec();
    let asked = Request::Interface { request, argument: taken };
    let Ok(answer) = service::ask(&asked, OnExec::Close) else {
        return Err(Errno(libc::ENODEV));
    };
    // SAFETY: The caller of `interface_ours` promises that `argument` addresses
    // an `ifreq`, and `INTERFACE.copied_out` is the size of one.
    unsafe { copy_out_reply(&answer.reply, INTERFACE, argument) }
}

unsafe fn ioctl_ours(
    fd: c_int,
    request: c_ulong,
    shape: Shape,
    argument: *mut c_void,
) -> Result<c_int, Errno> {
    // SAFETY: The caller of `ioctl_ours` promises that `argument` is valid for
    // reads of `shape.copied_in` octets. We copy them at once and do not keep
    // the slice.
    let taken = unsafe { memory::octets(argument, shape.copied_in) }?.to_vec();
    let reply = service::call(fd, Call::Ioctl { request, argument: taken })?;
    // SAFETY: The caller of `ioctl_ours` promises that `argument` is valid for
    // writes of `shape.copied_out` octets, which is what `copy_out_reply`
    // needs.
    unsafe { copy_out_reply(&reply, shape, argument) }
}

unsafe fn copy_out_reply(
    reply: &Reply,
    shape: Shape,
    argument: *mut c_void,
) -> Result<c_int, Errno> {
    if let Reply::Done { data, .. } = reply {
        if data.len() > shape.copied_out {
            return Err(Errno(libc::EPROTO));
        }
        // SAFETY: `data` is no longer than `shape.copied_out`, as we checked
        // above, and the caller of `copy_out_reply` promises that `argument` is
        // valid for writes of that many octets. `data` belongs to the reply, so
        // it does not overlap them.
        unsafe { memory::write(data, argument) }?;
    }
    result(reply)
}
