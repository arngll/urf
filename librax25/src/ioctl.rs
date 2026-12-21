// SPDX-License-Identifier: ISC

use std::mem;

use libc::{c_int, c_uint, c_ulong, c_void, ifreq, msghdr};
use rax25_wire::ioctl::{self, INTERFACE, Shape, TIOCINQ, TIOCOUTQ};
use rax25_wire::{Call, Family, Reply, Request};

use crate::errno::{Errno, returned};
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
        Target::Kernel => unsafe { kernel::ioctl(fd, request, argument) },
        Target::Interface => unsafe { interface(fd, request, argument) },
        Target::NextFrameLength => returned(unsafe { next_frame_length(fd, argument) }),
        Target::SendBufferSpace => returned(unsafe { send_buffer_space(fd, argument) }),
        Target::Ours(shape) => returned(unsafe { ioctl_ours(fd, request, shape, argument) }),
    }
}

pub(crate) unsafe fn interface(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    let saved_errno = Errno::last();
    let answer = if ioctl::changes_interface(request) {
        unsafe { kernel_change(fd, request, argument) }
    } else {
        unsafe { kernel::ioctl(fd, request, argument) }
    };
    if answer >= 0 || Errno::last() != Errno(libc::ENODEV) {
        return answer;
    }
    let asked = unsafe { interface_ours(request, argument) };
    saved_errno.set();
    returned(asked)
}

unsafe fn kernel_change(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    let given = match unsafe { memory::octets(argument, INTERFACE.copied_in) } {
        Ok(given) => given,
        Err(errno) => return returned(Err(errno)),
    };
    let mut named = [0u8; size_of::<ifreq>()];
    named[..libc::IFNAMSIZ].copy_from_slice(&given[..libc::IFNAMSIZ]);
    if unsafe { kernel::ioctl(fd, libc::SIOCGIFINDEX, named.as_mut_ptr().cast()) } < 0 {
        return -1;
    }
    unsafe { kernel::ioctl(fd, request, argument) }
}

fn target(fd: c_int, request: c_ulong) -> Target {
    if ioctl::shape(None, request).is_some() {
        return Target::Interface;
    }
    let shaped = FAMILIES.iter().any(|&family| ioctl::shape(Some(family), request).is_some());
    if !shaped && request != TIOCINQ && request != TIOCOUTQ {
        return Target::Kernel;
    }
    match owner::of(fd) {
        Owner::Ours(_) if request == TIOCINQ => Target::NextFrameLength,
        Owner::Ours(name) if name.family != Family::Packet && request == TIOCOUTQ => {
            Target::SendBufferSpace
        }
        Owner::Ours(name) => {
            ioctl::shape(Some(name.family), request).map_or(Target::Kernel, Target::Ours)
        }
        Owner::Kernel => Target::Kernel,
    }
}

unsafe fn next_frame_length(fd: c_int, argument: *mut c_void) -> Result<c_int, Errno> {
    let saved_errno = Errno::last();
    let mut rights = Rights::new();
    let mut message: msghdr = unsafe { mem::zeroed() };
    rights.set_control(&mut message);
    let length = unsafe { kernel::recvmsg(fd, &raw mut message, PEEKING) };
    drop(rights.attached(&message));
    if length < 0 && Errno::last() != Errno(libc::EAGAIN) {
        return Err(Errno::last());
    }
    saved_errno.set();
    let frame_length = length.max(0) as c_int;
    unsafe { memory::write(&frame_length.to_ne_bytes(), argument) }?;
    Ok(0)
}

unsafe fn send_buffer_space(fd: c_int, argument: *mut c_void) -> Result<c_int, Errno> {
    let mut send_buffer: c_int = 0;
    let mut length = size_of::<c_int>() as libc::socklen_t;
    let sized = unsafe {
        kernel::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            (&raw mut send_buffer).cast(),
            &raw mut length,
        )
    };
    if sized < 0 {
        return Err(Errno::last());
    }
    let mut unsent: c_int = 0;
    if unsafe { kernel::ioctl(fd, TIOCOUTQ as c_ulong, (&raw mut unsent).cast()) } < 0 {
        return Err(Errno::last());
    }
    let space = (send_buffer - unsent).max(0);
    unsafe { memory::write(&space.to_ne_bytes(), argument) }?;
    Ok(0)
}

unsafe fn interface_ours(request: c_ulong, argument: *mut c_void) -> Result<c_int, Errno> {
    let taken = unsafe { memory::octets(argument, INTERFACE.copied_in) }?.to_vec();
    let asked = Request::Interface { request, argument: taken };
    let Ok(answer) = service::ask(&asked, None, OnExec::Close) else {
        return Err(Errno(libc::ENODEV));
    };
    unsafe { copy_out_reply(&answer.reply, INTERFACE, argument) }
}

unsafe fn ioctl_ours(
    fd: c_int,
    request: c_ulong,
    shape: Shape,
    argument: *mut c_void,
) -> Result<c_int, Errno> {
    let taken = unsafe { memory::octets(argument, shape.copied_in) }?.to_vec();
    let reply = service::call(fd, Call::Ioctl { request, argument: taken })?;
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
        unsafe { memory::write(data, argument) }?;
    }
    result(reply)
}
