// SPDX-License-Identifier: ISC

use std::array;
use std::mem;
use std::ptr;

use libc::{
    c_int, c_uint, cmsghdr, iovec, msghdr, pollfd, sockaddr_un, socklen_t, timespec, timeval,
};
use rax25_wire::{Head, Monotonic, ReplyHead, SOCKET_PATH, SOCKET_VARIABLE_CSTR};

use super::{
    Answer, Attachment, Control, Failure, MOST_DATA_BUFFERS, OnExec, OnSignal, Waited, address_of,
    checked_reply_length, errno_of, fits_in_a_message, lost, not_connected,
};
use crate::descriptor::Descriptor;
use crate::errno::{Errno, preserving_errno};
use crate::signal::Blocked;
use crate::{environment, kernel, memory};

const LONGEST_WAIT_SECONDS: i64 = 5;

impl Answer {
    fn close_attached(&mut self) {
        if let Some(attached) = self.attached.take() {
            attached.close();
        }
    }
}

#[repr(C)]
pub(crate) struct Rights<const N: usize = 1> {
    header: cmsghdr,
    fds: [c_int; N],
}

impl Rights {
    pub(crate) fn attached(&self, header: &msghdr) -> Option<Descriptor> {
        let control = Control {
            length: header.msg_controllen as _,
            level: self.header.cmsg_level,
            kind: self.header.cmsg_type,
        };
        match control.attachment() {
            Attachment::Nothing => None,
            Attachment::Descriptor => Some(Descriptor::new(self.fds[0])),
            Attachment::ProcessDescriptor => {
                Descriptor::new(self.fds[0]).close();
                None
            }
        }
    }
}

impl<const N: usize> Rights<N> {
    // SAFETY: `CMSG_LEN` only does arithmetic on its argument and uses no
    // memory.
    const LENGTH: c_uint = unsafe { libc::CMSG_LEN(size_of::<[c_int; N]>() as c_uint) };

    pub(crate) fn new() -> Self {
        // SAFETY: `Rights` holds a `cmsghdr` and an array of descriptors, all
        // of them integers, which may be zero.
        unsafe { mem::zeroed() }
    }

    pub(crate) fn set_control_for_receiving(&mut self, header: &mut msghdr) {
        header.msg_control = ptr::from_mut(self).cast();
        header.msg_controllen = Self::LENGTH as _;
    }

    pub(crate) fn descriptors(&self) -> [Option<Descriptor>; N] {
        let control = Control {
            length: self.header.cmsg_len as _,
            level: self.header.cmsg_level,
            kind: self.header.cmsg_type,
        };
        let count = control.descriptors();
        array::from_fn(|at| if at < count { Some(Descriptor::new(self.fds[at])) } else { None })
    }

    fn with_fds(fds: [c_int; N]) -> Self {
        let mut rights = Self::new();
        rights.header.cmsg_len = Self::LENGTH as _;
        rights.header.cmsg_level = libc::SOL_SOCKET;
        rights.header.cmsg_type = libc::SCM_RIGHTS;
        rights.fds = fds;
        rights
    }

    fn set_control_for_sending(&mut self, header: &mut msghdr) {
        header.msg_control = ptr::from_mut(self).cast();
        header.msg_controllen = size_of::<Self>() as _;
    }
}

pub(crate) unsafe fn ask(
    head: Head,
    data: &[iovec],
    reply_data: iovec,
    on_exec: OnExec,
) -> Result<Answer, Failure> {
    // SAFETY: The caller of `ask` promises that `reply_data` is valid for
    // writes, which is what `exchange` needs.
    unsafe { exchange(head, data, reply_data, [], on_exec, OnSignal::Interrupt) }
}

pub(crate) unsafe fn ask_restarting(
    head: Head,
    data: &[iovec],
    reply_data: iovec,
) -> Result<Answer, Failure> {
    // SAFETY: The caller of `ask_restarting` promises that `reply_data` is
    // valid for writes, which is what `exchange` needs.
    let mut answer =
        unsafe { exchange(head, data, reply_data, [], OnExec::Close, OnSignal::Restart) }?;
    answer.close_attached();
    Ok(answer)
}

pub(crate) unsafe fn call_into(
    fd: c_int,
    head: Head,
    data: &[iovec],
    reply_data: iovec,
) -> Result<Answer, Errno> {
    // SAFETY: The caller of `call_into` promises that `reply_data` is valid for
    // writes, which is what `ask_about` needs.
    unsafe { ask_about(fd, head, data, reply_data, OnSignal::Interrupt) }
}

pub(crate) fn forward(fd: c_int, head: Head, data: &[iovec]) -> Result<c_int, Errno> {
    call(fd, head, data, OnSignal::Interrupt)?.result()
}

pub(crate) fn call_until_signaled(
    fd: c_int,
    head: Head,
    data: &[iovec],
    blocked: &Blocked,
) -> Result<Waited, Errno> {
    let exchanged = preserving_errno(|| {
        let connection = sent(head, data, [fd], OnSignal::Blocked)?;
        let waited = answered_or_signaled(&connection, blocked);
        connection.close();
        waited
    });
    exchanged.map_err(errno_of)
}

fn answered_or_signaled(connection: &Descriptor, blocked: &Blocked) -> Result<Waited, Failure> {
    let interrupted_by =
        blocked.interrupted_before_readable(connection.raw()).map_err(Failure::Errno)?;
    if interrupted_by.is_some() {
        send(connection, Head::interrupted(), &[], [], OnSignal::Blocked)?;
    }
    // SAFETY: `memory::NONE` has no octets, so nothing is written to it.
    let mut answer =
        unsafe { receive(connection, memory::NONE, OnExec::Close, OnSignal::Blocked) }?;
    answer.close_attached();
    Ok(Waited { answer, interrupted_by })
}

pub(crate) fn call_with_signals_blocked(fd: c_int, head: Head) -> Result<Answer, Errno> {
    call(fd, head, &[], OnSignal::Blocked)
}

pub(crate) fn call_restarting(fd: c_int, head: Head, data: &[iovec]) -> Result<Answer, Errno> {
    call(fd, head, data, OnSignal::Restart)
}

pub(crate) fn empty_read(fd: c_int, peeked: bool, entered: Monotonic) -> Result<c_int, Errno> {
    call(fd, Head::empty_read(peeked, entered), &[], OnSignal::Restart)?.result()
}

pub(crate) fn set_error(fd: c_int, errno: Errno) {
    let _ = call(fd, Head::set_error(errno.0), &[], OnSignal::Restart);
}

pub(crate) fn pending_error(fd: c_int) -> Option<Errno> {
    let mut error = [0; size_of::<c_int>()];
    let head = Head::get_sock_opt(libc::SOL_SOCKET, libc::SO_ERROR, error.len() as u32);
    let reply_data = iovec { iov_base: error.as_mut_ptr().cast(), iov_len: error.len() };
    // SAFETY: `reply_data` is `error`, with its own size. It is a local that
    // outlives the call.
    let answer = unsafe { ask_about(fd, head, &[], reply_data, OnSignal::Restart) }.ok()?;
    answer.result().ok()?;
    match c_int::from_ne_bytes(error) {
        0 => None,
        errno => Some(Errno(errno)),
    }
}

pub(crate) fn give_back(fd: c_int, call: &Descriptor) {
    let attached = [fd, call.raw()];
    let on_signal = OnSignal::Restart;
    // SAFETY: `memory::NONE` has no octets, so nothing is written to it.
    let given = unsafe {
        exchange(Head::give_back(), &[], memory::NONE, attached, OnExec::Close, on_signal)
    };
    if let Ok(mut answer) = given {
        answer.close_attached();
    }
}

fn call(fd: c_int, head: Head, data: &[iovec], on_signal: OnSignal) -> Result<Answer, Errno> {
    // SAFETY: `memory::NONE` has no octets, so nothing is written to it.
    unsafe { ask_about(fd, head, data, memory::NONE, on_signal) }
}

unsafe fn ask_about(
    fd: c_int,
    head: Head,
    data: &[iovec],
    reply_data: iovec,
    on_signal: OnSignal,
) -> Result<Answer, Errno> {
    // SAFETY: The caller of `ask_about` promises that `reply_data` is valid for
    // writes, which is what `exchange` needs.
    let exchanged = unsafe { exchange(head, data, reply_data, [fd], OnExec::Close, on_signal) };
    let mut answer = exchanged.map_err(errno_of)?;
    answer.close_attached();
    Ok(answer)
}

unsafe fn exchange<const N: usize>(
    head: Head,
    data: &[iovec],
    reply_data: iovec,
    attached: [c_int; N],
    on_exec: OnExec,
    on_signal: OnSignal,
) -> Result<Answer, Failure> {
    preserving_errno(|| {
        let connection = sent(head, data, attached, on_signal)?;
        // SAFETY: The caller of `exchange` promises that `reply_data` is valid
        // for writes, which is what `receive` needs.
        let answer = unsafe { receive(&connection, reply_data, on_exec, on_signal) };
        connection.close();
        answer
    })
}

fn sent<const N: usize>(
    head: Head,
    data: &[iovec],
    attached: [c_int; N],
    on_signal: OnSignal,
) -> Result<Descriptor, Failure> {
    // SAFETY: `data` is a slice, so it holds as many `iovec` structures as its
    // length says.
    let data_length = unsafe { memory::total_length(data.as_ptr(), data.len()) };
    fits_in_a_message(&head, data_length)?;
    let connection = connect(on_signal)?;
    if let Err(failure) = send(&connection, head, data, attached, on_signal) {
        connection.close();
        return Err(failure);
    }
    Ok(connection)
}

fn retry_on_eintr<T: From<i8> + PartialOrd>(on_signal: OnSignal, mut call: impl FnMut() -> T) -> T {
    loop {
        let result = call();
        if result >= T::from(0) || !on_signal.repeats_after(Errno::last()) {
            return result;
        }
    }
}

fn service_address() -> Result<(sockaddr_un, socklen_t), Failure> {
    let path = match environment::variable(SOCKET_VARIABLE_CSTR) {
        Some(path) => path.to_bytes(),
        None => SOCKET_PATH.as_bytes(),
    };
    address_of(path)
}

fn connect(on_signal: OnSignal) -> Result<Descriptor, Failure> {
    let fd = kernel::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0);
    if fd < 0 {
        return Err(Failure::Errno(Errno::last()));
    }
    let connection = Descriptor::new(fd);
    if let Err(failure) = connect_to_service(&connection, on_signal) {
        connection.close();
        return Err(failure);
    }
    Ok(connection)
}

fn connect_to_service(connection: &Descriptor, on_signal: OnSignal) -> Result<(), Failure> {
    let (address, length) = service_address()?;
    if on_signal == OnSignal::Blocked {
        bound_sending(connection)?;
    }
    let address = (&raw const address).cast();
    // SAFETY: `address` points to the `sockaddr_un` that `service_address`
    // returned, which is a local that outlives the call. `length` counts the
    // path and its terminating null, and `address_of` checked that they fit in
    // it.
    if retry_on_eintr(on_signal, || unsafe {
        kernel::connect_without_cancellation(connection.raw(), address, length)
    }) < 0
    {
        return Err(not_connected(Errno::last(), on_signal));
    }
    Ok(())
}

fn bound_sending(connection: &Descriptor) -> Result<(), Failure> {
    let longest = timeval { tv_sec: LONGEST_WAIT_SECONDS, tv_usec: 0 };
    // SAFETY: `longest` is a local `timeval` that outlives the call, which is
    // what `SO_SNDTIMEO` takes, and the length is the size of one.
    let set = unsafe {
        kernel::setsockopt(
            connection.raw(),
            libc::SOL_SOCKET,
            libc::SO_SNDTIMEO,
            (&raw const longest).cast(),
            size_of::<timeval>() as socklen_t,
        )
    };
    if set < 0 { Err(Failure::Errno(Errno::last())) } else { Ok(()) }
}

fn until_answered(connection: &Descriptor) -> Result<(), Failure> {
    let mut left = timespec { tv_sec: LONGEST_WAIT_SECONDS, tv_nsec: 0 };
    let mut polled = [pollfd { fd: connection.raw(), events: libc::POLLIN, revents: 0 }];
    let ready = retry_on_eintr(OnSignal::Blocked, || kernel::ppoll(&mut polled, Some(&mut left)));
    match ready {
        0 => Err(Failure::Errno(Errno(libc::ETIMEDOUT))),
        1.. => Ok(()),
        _ => Err(Failure::Errno(Errno::last())),
    }
}

fn send<const N: usize>(
    connection: &Descriptor,
    head: Head,
    data: &[iovec],
    attached: [c_int; N],
    on_signal: OnSignal,
) -> Result<(), Failure> {
    let mut buffers = [memory::NONE; 1 + MOST_DATA_BUFFERS];
    buffers[0] = memory::octets(head.octets());
    buffers[1..=data.len()].copy_from_slice(data);
    let mut rights = Rights::with_fds(attached);
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut header: msghdr = unsafe { mem::zeroed() };
    header.msg_iov = buffers.as_mut_ptr();
    header.msg_iovlen = (1 + data.len()) as _;
    if N > 0 {
        rights.set_control_for_sending(&mut header);
    }
    // SAFETY: `header` names `buffers`, with the number of them in use, and
    // possibly `rights`, with its own size. They are locals that outlive the
    // closure, as is `head`, which the first buffer names. The kernel only
    // reads what the buffers name, and fails with `EFAULT` when the program
    // gave an address that cannot be read.
    let sent =
        || unsafe { kernel::sendmsg(connection.raw(), &raw const header, libc::MSG_NOSIGNAL) };
    if retry_on_eintr(on_signal, sent) < 0 {
        return Err(lost(Errno::last(), on_signal));
    }
    Ok(())
}

unsafe fn receive(
    connection: &Descriptor,
    reply_data: iovec,
    on_exec: OnExec,
    on_signal: OnSignal,
) -> Result<Answer, Failure> {
    if on_signal == OnSignal::Blocked {
        until_answered(connection)?;
    }
    let length = waiting_length(connection, on_signal)?;
    let mut head = [0; ReplyHead::LONGEST];
    // SAFETY: The caller of `receive` promises that `reply_data` is valid for
    // writes, which is what `receive_into` needs.
    let attached = unsafe { receive_into(&mut head, reply_data, connection, on_exec, on_signal) }?;
    match Answer::read(&head, length) {
        Ok(answer) if matches!(answer.reply, ReplyHead::Done { .. }) => {
            Ok(Answer { attached, ..answer })
        }
        without_descriptor => {
            if let Some(attached) = attached {
                attached.close();
            }
            without_descriptor
        }
    }
}

fn waiting_length(connection: &Descriptor, on_signal: OnSignal) -> Result<usize, Failure> {
    let flags = libc::MSG_PEEK | libc::MSG_TRUNC;
    // SAFETY: The buffer is null and its length is 0, so the kernel writes no
    // data, and the null address says that we do not want the sender's.
    let length = retry_on_eintr(on_signal, || unsafe {
        let (data, address) = (ptr::null_mut(), ptr::null_mut());
        kernel::recvfrom(connection.raw(), data, 0, flags, address, ptr::null_mut())
    });
    let length = usize::try_from(length).map_err(|_| lost(Errno::last(), on_signal))?;
    checked_reply_length(length)
}

unsafe fn receive_into(
    head: &mut [u8; ReplyHead::LONGEST],
    reply_data: iovec,
    connection: &Descriptor,
    on_exec: OnExec,
    on_signal: OnSignal,
) -> Result<Option<Descriptor>, Failure> {
    let mut buffers =
        [iovec { iov_base: head.as_mut_ptr().cast(), iov_len: head.len() }, reply_data];
    let mut rights = Rights::new();
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut header: msghdr = unsafe { mem::zeroed() };
    header.msg_iov = buffers.as_mut_ptr();
    header.msg_iovlen = buffers.len() as _;
    rights.set_control_for_receiving(&mut header);
    let flags = match on_exec {
        OnExec::Close => libc::MSG_CMSG_CLOEXEC,
        OnExec::Keep => 0,
    };
    // SAFETY: `header` names `buffers`, with their number, and `rights`, with a
    // length that is no greater than its size. All of them are locals that
    // outlive the closure. The first buffer is `head`, which we have borrowed
    // mutably, and the caller of `receive_into` promises that the second,
    // `reply_data`, is valid for writes.
    let received = retry_on_eintr(on_signal, || unsafe {
        kernel::recvmsg(connection.raw(), &raw mut header, flags)
    });
    if received < 0 {
        return Err(lost(Errno::last(), on_signal));
    }
    Ok(rights.attached(&header))
}
