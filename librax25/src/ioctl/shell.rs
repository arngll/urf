// SPDX-License-Identifier: ISC

use std::mem::{self, MaybeUninit};
use std::ptr;

use libc::{c_int, c_uint, c_ulong, c_void, ifconf, ifreq, iovec, msghdr};
use rax25_wire::Head;
use rax25_wire::ioctl::{self, INTERFACE, Shape, TIOCOUTQ};

use super::{
    Choice, Target, choose, choose_on, frame_length, free_space, result_of, whole_entries,
};
use crate::errno::{Errno, preserving_errno, returned};
use crate::service::{self, Rights};
use crate::{kernel, memory, owner};

const PEEKING: c_int =
    libc::MSG_PEEK | libc::MSG_TRUNC | libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ioctl(fd: c_int, request: c_ulong, argument: *mut c_void) -> c_int {
    let request = c_ulong::from(request as c_uint);
    match target(fd, request) {
        // SAFETY: The caller of `ioctl` must pass the argument that `request`
        // takes, and we pass it on unchanged. If the request takes none, the
        // kernel does not use `argument`.
        Target::Kernel => unsafe { kernel::ioctl(fd, request, argument) },
        Target::Refused => returned(Err(Errno(libc::EINVAL))),
        // SAFETY: `target` found that `request` takes an `ifreq` on this
        // socket, so the caller of `ioctl` must have passed a pointer to one
        // that we may read and write.
        Target::Interface => unsafe { interface(fd, request, argument) },
        // SAFETY: `request` is `SIOCGIFCONF`, for which the caller of `ioctl`
        // must pass a pointer to an `ifconf` that we may read and write, and
        // whose buffer is null or as long as it says.
        Target::InterfaceList => unsafe { interface_list(fd, argument) },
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
    if argument.is_null() {
        return returned(Err(Errno(libc::EFAULT)));
    }
    let mut named = MaybeUninit::<ifreq>::zeroed();
    // SAFETY: `argument` is not null, so the caller of `kernel_change` promises
    // that it addresses an `ifreq`, which starts with a name of `IFNAMSIZ`
    // octets. `named` is a local as long as an `ifreq`, so the two do not
    // overlap. The copy is of plain octets, and those after the name's null
    // need not be initialized.
    unsafe {
        ptr::copy_nonoverlapping(argument.cast::<u8>(), named.as_mut_ptr().cast(), libc::IFNAMSIZ);
    }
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
    match choose(request) {
        Choice::Made(target) => return target,
        Choice::NeedsDomain => {
            let domain = preserving_errno(|| integer_option(fd, libc::SO_DOMAIN));
            if domain == Ok(libc::AF_INET) {
                return Target::Interface;
            }
        }
        Choice::NeedsOwner => {}
    }
    choose_on(owner::of(fd), request)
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
    let peeked = usize::try_from(length).map_err(|_| Errno::last());
    let frame_length = frame_length(peeked)?;
    if peeked.is_ok()
        && let Some(attached) = rights.attached(&message)
    {
        attached.close();
    }
    saved_errno.set();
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
    let space = free_space(send_buffer, unsent);
    // SAFETY: The caller of `send_buffer_space` promises that `argument` is
    // valid for writes of a `c_int`, and that is how many octets we write.
    unsafe { memory::write(&space.to_ne_bytes(), argument) }?;
    Ok(0)
}

unsafe fn interface_ours(request: c_ulong, argument: *mut c_void) -> Result<c_int, Errno> {
    let head = Head::interface(request);
    let given = memory::given(argument, INTERFACE.copied_in)?;
    let reply_data = iovec { iov_base: argument, iov_len: INTERFACE.copied_out };
    // SAFETY: The caller of `interface_ours` promises that `argument` addresses
    // an `ifreq` that we may write, and `INTERFACE.copied_out` is the size of
    // one.
    let Ok(answer) = (unsafe { service::ask_restarting(head, &[given], reply_data) }) else {
        return Err(Errno(libc::ENODEV));
    };
    result_of(&answer, INTERFACE)
}

unsafe fn interface_list(fd: c_int, argument: *mut c_void) -> c_int {
    if argument.is_null() {
        return returned(Err(Errno(libc::EFAULT)));
    }
    let list = argument.cast::<ifconf>();
    // SAFETY: `list` is not null, so the caller of `interface_list` promises
    // that it addresses an `ifconf` that we may read.
    let given = unsafe { list.read() };
    // SAFETY: `argument` is what the caller of `interface_list` passed for
    // `SIOCGIFCONF`, and we pass it on unchanged.
    let answer = unsafe { kernel::ioctl(fd, libc::SIOCGIFCONF, argument) };
    if answer < 0 {
        return answer;
    }
    // SAFETY: `list` addresses an `ifconf` that we may read, as above, and the
    // kernel is done with it.
    let kernels_length = unsafe { (*list).ifc_len };
    // SAFETY: Both members of the union are pointers to the same buffer.
    let buffer = unsafe { given.ifc_ifcu.ifcu_buf };
    let added = if buffer.is_null() {
        // SAFETY: `memory::NONE` has no octets, so nothing is written to it.
        unsafe { interfaces_ours(memory::NONE) }
    } else {
        let room = whole_entries(given.ifc_len, kernels_length);
        let after_kernels = buffer.wrapping_add(kernels_length as usize);
        let reply_data = iovec { iov_base: after_kernels.cast(), iov_len: room };
        // SAFETY: The caller of `interface_list` promises that `buffer` is
        // valid for writes of `ifc_len` octets as given. The kernel wrote the
        // first `kernels_length` of them, and `room` is no more than the rest.
        unsafe { interfaces_ours(reply_data) }.min(room)
    };
    // SAFETY: `list` addresses an `ifconf` that we may write, as above.
    unsafe { (*list).ifc_len = kernels_length + added as c_int };
    answer
}

unsafe fn interfaces_ours(reply_data: iovec) -> usize {
    let head = Head::interface(libc::SIOCGIFCONF);
    // SAFETY: The caller of `interfaces_ours` promises that `reply_data` is
    // valid for writes.
    let asked = unsafe { service::ask_restarting(head, &[], reply_data) };
    asked.map_or(0, |answer| answer.data_length)
}

unsafe fn ioctl_ours(
    fd: c_int,
    request: c_ulong,
    shape: Shape,
    argument: *mut c_void,
) -> Result<c_int, Errno> {
    let given = memory::given(argument, shape.copied_in)?;
    let reply_data = iovec { iov_base: argument, iov_len: shape.copied_out };
    // SAFETY: The caller of `ioctl_ours` promises that `argument` is valid for
    // writes of `shape.copied_out` octets.
    let answer = unsafe { service::call_into(fd, Head::ioctl(request), &[given], reply_data) }?;
    result_of(&answer, shape)
}
