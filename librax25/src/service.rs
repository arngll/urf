// SPDX-License-Identifier: ISC

use std::mem::{self, offset_of};
use std::ptr;

use libc::{
    c_char, c_int, c_uint, cmsghdr, iovec, msghdr, pollfd, sa_family_t, sockaddr_un, socklen_t,
    timespec, timeval,
};
use rax25_wire::{Head, LONGEST_MESSAGE, Monotonic, ReplyHead, SOCKET_PATH, SOCKET_VARIABLE_CSTR};

use crate::errno::{Errno, preserving_errno};
use crate::kernel::{self, Descriptor};
use crate::signal::{Blocked, Handler};
use crate::{environment, memory};

#[cfg(test)]
mod tests;

pub(crate) const MOST_DATA_BUFFERS: usize = 16;
const PATH: usize = offset_of!(sockaddr_un, sun_path);
const LONGEST_WAIT_SECONDS: i64 = 5;
// SAFETY: `CMSG_LEN` only does arithmetic on its argument and uses no memory.
const RIGHTS: c_uint = unsafe { libc::CMSG_LEN(size_of::<c_int>() as c_uint) };
const SCM_PIDFD: c_int = 4;

#[derive(Clone, Copy)]
pub(crate) enum OnExec {
    Close,
    Keep,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OnSignal {
    Interrupt,
    Restart,
    Blocked,
}

#[derive(Clone, Copy)]
pub(crate) enum Failure {
    Absent,
    Errno(Errno),
}

pub(crate) struct Waited {
    pub(crate) answer: Answer,
    pub(crate) interrupted_by: Option<Handler>,
}

pub(crate) struct Answer {
    pub(crate) reply: ReplyHead,
    pub(crate) data_length: usize,
    pub(crate) attached: Option<Descriptor>,
}

impl Answer {
    pub(crate) fn result(&self) -> Result<c_int, Errno> {
        match self.reply {
            ReplyHead::Done { result } => c_int::try_from(result).map_err(|_| Errno(libc::EPROTO)),
            ReplyHead::Failed { errno } => Err(Errno(errno)),
            ReplyHead::Fill => Err(Errno(libc::EPROTO)),
        }
    }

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
    pub(crate) fn new() -> Self {
        // SAFETY: `Rights` holds a `cmsghdr` and an array of descriptors, all
        // of them integers, which may be zero.
        unsafe { mem::zeroed() }
    }

    pub(crate) fn set_control_for_receiving(&mut self, header: &mut msghdr) {
        header.msg_control = ptr::from_mut(self).cast();
        header.msg_controllen = RIGHTS as _;
    }

    pub(crate) fn attached(&self, header: &msghdr) -> Option<Descriptor> {
        if header.msg_controllen < RIGHTS as _ || self.header.cmsg_level != libc::SOL_SOCKET {
            return None;
        }
        match self.header.cmsg_type {
            libc::SCM_RIGHTS => Some(Descriptor::new(self.fds[0])),
            SCM_PIDFD => {
                Descriptor::new(self.fds[0]).close();
                None
            }
            _ => None,
        }
    }
}

impl<const N: usize> Rights<N> {
    fn with_fds(fds: [c_int; N]) -> Self {
        // SAFETY: `Rights` holds a `cmsghdr` and an array of descriptors, all
        // of them integers, which may be zero.
        let mut rights: Self = unsafe { mem::zeroed() };
        // SAFETY: `CMSG_LEN` only does arithmetic on its argument and uses no
        // memory.
        rights.header.cmsg_len = unsafe { libc::CMSG_LEN(size_of::<[c_int; N]>() as c_uint) } as _;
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

fn errno_of(failure: Failure) -> Errno {
    match failure {
        Failure::Absent => Errno(libc::ENOTCONN),
        Failure::Errno(errno) => errno,
    }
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
    if data_length > LONGEST_MESSAGE - head.octets().len() {
        return Err(Failure::Errno(Errno(libc::EMSGSIZE)));
    }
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
        if result >= T::from(0)
            || on_signal == OnSignal::Interrupt
            || Errno::last() != Errno(libc::EINTR)
        {
            return result;
        }
    }
}

fn lost(errno: Errno, on_signal: OnSignal) -> Failure {
    match errno {
        Errno(libc::EAGAIN) if on_signal == OnSignal::Blocked => {
            Failure::Errno(Errno(libc::ETIMEDOUT))
        }
        Errno(libc::ECONNRESET | libc::EPIPE) => Failure::Absent,
        errno => Failure::Errno(errno),
    }
}

fn service_address() -> Result<(sockaddr_un, socklen_t), Failure> {
    let path = match environment::variable(SOCKET_VARIABLE_CSTR) {
        Some(path) => path.to_bytes(),
        None => SOCKET_PATH.as_bytes(),
    };
    // SAFETY: `sockaddr_un` holds only integers, and zero is a valid value for
    // each of them.
    let mut address: sockaddr_un = unsafe { mem::zeroed() };
    address.sun_family = libc::AF_UNIX as sa_family_t;
    if path.len() >= address.sun_path.len() {
        return Err(Failure::Absent);
    }
    for (slot, octet) in address.sun_path.iter_mut().zip(path) {
        *slot = *octet as c_char;
    }
    Ok((address, (PATH + path.len() + 1) as socklen_t))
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
    // path and its terminating null, and `service_address` checked that they
    // fit in it.
    if retry_on_eintr(on_signal, || unsafe {
        kernel::connect_without_cancellation(connection.raw(), address, length)
    }) < 0
    {
        return match Errno::last() {
            Errno(libc::ENOENT | libc::ECONNREFUSED) => Err(Failure::Absent),
            errno => Err(lost(errno, on_signal)),
        };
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
    if length > LONGEST_MESSAGE {
        return Err(Failure::Errno(Errno(libc::EPROTO)));
    }
    let mut head = [0; ReplyHead::LONGEST];
    // SAFETY: The caller of `receive` promises that `reply_data` is valid for
    // writes, which is what `receive_into` needs.
    let attached = unsafe { receive_into(&mut head, reply_data, connection, on_exec, on_signal) }?;
    let reply = ReplyHead::read(&head[..length.min(ReplyHead::LONGEST)]);
    let Ok(ReplyHead::Done { result }) = reply else {
        if let Some(attached) = attached {
            attached.close();
        }
        let reply = reply.map_err(|_| Failure::Errno(Errno(libc::EPROTO)))?;
        return Ok(Answer { reply, data_length: 0, attached: None });
    };
    let data_length = length - ReplyHead::LONGEST;
    Ok(Answer { reply: ReplyHead::Done { result }, data_length, attached })
}

fn waiting_length(connection: &Descriptor, on_signal: OnSignal) -> Result<usize, Failure> {
    let flags = libc::MSG_PEEK | libc::MSG_TRUNC;
    // SAFETY: The buffer is null and its length is 0, so the kernel writes no
    // data, and the null address says that we do not want the sender's.
    let length = retry_on_eintr(on_signal, || unsafe {
        let (data, address) = (ptr::null_mut(), ptr::null_mut());
        kernel::recvfrom(connection.raw(), data, 0, flags, address, ptr::null_mut())
    });
    match length {
        0 => Err(Failure::Absent),
        length => usize::try_from(length).map_err(|_| lost(Errno::last(), on_signal)),
    }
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
