// SPDX-License-Identifier: ISC

use std::mem;

use libc::{c_int, c_uint, c_ulong, c_void, ifreq, msghdr};
use rax25_wire::ioctl::{self, INTERFACE, Shape, TIOCINQ};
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
    Waiting,
    Ours(Shape),
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ioctl(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    let request = c_ulong::from(request as c_uint);
    match target(fd, request) {
        Target::Kernel => unsafe { kernel::ioctl(fd, request, argument) },
        Target::Interface => unsafe { interface(fd, request, argument) },
        Target::Waiting => returned(unsafe { waiting(fd, argument) }),
        Target::Ours(shape) => returned(unsafe { ioctl_ours(fd, request, shape, argument) }),
    }
}

pub(crate) unsafe fn interface(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    let program = Errno::last();
    let answer = if ioctl::changes_interface(request) {
        unsafe { kernel_change(fd, request, argument) }
    } else {
        unsafe { kernel::ioctl(fd, request, argument) }
    };
    if answer >= 0 || Errno::last() != Errno(libc::ENODEV) {
        return answer;
    }
    let asked = unsafe { interface_ours(request, argument) };
    program.set();
    returned(asked)
}

unsafe fn kernel_change(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    let mut named: ifreq = unsafe { mem::zeroed() };
    let given = match unsafe { memory::octets(argument, INTERFACE.takes) } {
        Ok(given) => given,
        Err(errno) => return returned(Err(errno)),
    };
    let name = &given[..libc::IFNAMSIZ];
    unsafe { memory::write(name, (&raw mut named).cast()) }.ok();
    if unsafe { kernel::ioctl(fd, libc::SIOCGIFINDEX, (&raw mut named).cast()) } < 0 {
        return -1;
    }
    unsafe { kernel::ioctl(fd, request, argument) }
}

fn target(fd: c_int, request: c_ulong) -> Target {
    if ioctl::shape(None, request).is_some() {
        return Target::Interface;
    }
    let shaped = FAMILIES.iter().any(|&family| ioctl::shape(Some(family), request).is_some());
    if !shaped {
        return Target::Kernel;
    }
    match owner::of(fd) {
        Owner::Ours(name) if name.family == Family::Packet && request == TIOCINQ => Target::Waiting,
        Owner::Ours(name) => {
            ioctl::shape(Some(name.family), request).map_or(Target::Kernel, Target::Ours)
        }
        Owner::Kernel => Target::Kernel,
    }
}

unsafe fn waiting(fd: c_int, argument: *mut c_void) -> Result<c_int, Errno> {
    let program = Errno::last();
    let mut rights = Rights::new();
    let mut message: msghdr = unsafe { mem::zeroed() };
    rights.room_in(&mut message);
    let length = unsafe { kernel::recvmsg(fd, &raw mut message, PEEKING) };
    drop(rights.attached(&message));
    if length < 0 && Errno::last() != Errno(libc::EAGAIN) {
        return Err(Errno::last());
    }
    program.set();
    let waiting = length.max(0) as c_int;
    unsafe { memory::write(&waiting.to_ne_bytes(), argument) }?;
    Ok(0)
}

unsafe fn interface_ours(request: c_ulong, argument: *mut c_void) -> Result<c_int, Errno> {
    let taken = unsafe { memory::octets(argument, INTERFACE.takes) }?.to_vec();
    let asked = Request::Interface { request, argument: taken };
    let Ok(answer) = service::ask(&asked, None, OnExec::Close) else {
        return Err(Errno(libc::ENODEV));
    };
    unsafe { given(&answer.reply, INTERFACE, argument) }
}

unsafe fn ioctl_ours(
    fd: c_int,
    request: c_ulong,
    shape: Shape,
    argument: *mut c_void,
) -> Result<c_int, Errno> {
    let taken = unsafe { memory::octets(argument, shape.takes) }?.to_vec();
    let reply = service::call(fd, Call::Ioctl { request, argument: taken })?;
    unsafe { given(&reply, shape, argument) }
}

unsafe fn given(reply: &Reply, shape: Shape, argument: *mut c_void) -> Result<c_int, Errno> {
    if let Reply::Done { data, .. } = reply {
        if data.len() > shape.gives {
            return Err(Errno(libc::EPROTO));
        }
        unsafe { memory::write(data, argument) }?;
    }
    result(reply)
}
