// SPDX-License-Identifier: ISC

use std::ffi::OsString;
use std::mem::{self, offset_of};
use std::os::unix::ffi::OsStrExt;
use std::ptr;

use libc::{
    c_char, c_int, c_uint, cmsghdr, iovec, msghdr, pollfd, sa_family_t, sockaddr_un, socklen_t,
    timespec, timeval,
};
use rax25_wire::{
    Call, Interrupted, LONGEST_MESSAGE, Monotonic, Reply, Request, SOCKET_PATH, SOCKET_VARIABLE,
};

use crate::errno::{Errno, preserving_errno};
use crate::kernel::{self, Descriptor};
use crate::signal::{Blocked, Handler};

const PATH: usize = offset_of!(sockaddr_un, sun_path);
const SHORT_REPLY: usize = 256;
const LONGEST_WAIT_SECONDS: i64 = 5;
// SAFETY: `CMSG_LEN` only does arithmetic on its argument and uses no memory.
const RIGHTS: c_uint = unsafe { libc::CMSG_LEN(size_of::<c_int>() as c_uint) };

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
    pub(crate) reply: Reply,
    pub(crate) interrupted_by: Option<Handler>,
}

pub(crate) struct Answer {
    pub(crate) reply: Reply,
    pub(crate) attached: Option<Descriptor>,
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
        let carried = header.msg_controllen >= RIGHTS as _
            && self.header.cmsg_level == libc::SOL_SOCKET
            && self.header.cmsg_type == libc::SCM_RIGHTS;
        carried.then(|| Descriptor::new(self.fds[0]))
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

pub(crate) fn ask(request: &Request, on_exec: OnExec) -> Result<Answer, Failure> {
    exchange(request, [], on_exec, OnSignal::Interrupt)
}

pub(crate) fn call(fd: c_int, call: Call) -> Result<Reply, Errno> {
    ask_about(fd, &Request::Call(call), OnSignal::Interrupt)
}

pub(crate) fn call_until_signaled(
    fd: c_int,
    call: Call,
    blocked: &Blocked,
) -> Result<Waited, Errno> {
    let exchanged = preserving_errno(|| {
        let connection = sent(&Request::Call(call), [fd], OnSignal::Blocked)?;
        let interrupted_by =
            blocked.interrupted_before_readable(connection.raw()).map_err(Failure::Errno)?;
        if interrupted_by.is_some() {
            send(&connection, &Interrupted.write(), [], OnSignal::Blocked)?;
        }
        let answer = receive(&connection, OnExec::Close, OnSignal::Blocked)?;
        Ok(Waited { reply: answer.reply, interrupted_by })
    });
    exchanged.map_err(errno_of)
}

pub(crate) fn call_with_signals_blocked(fd: c_int, call: Call) -> Result<Reply, Errno> {
    ask_about(fd, &Request::Call(call), OnSignal::Blocked)
}

pub(crate) fn forward(fd: c_int, call: Call) -> Result<c_int, Errno> {
    result(&self::call(fd, call)?)
}

pub(crate) fn call_restarting(fd: c_int, call: Call) -> Result<Reply, Errno> {
    ask_about(fd, &Request::Call(call), OnSignal::Restart)
}

pub(crate) fn empty_read(fd: c_int, peeked: bool, entered: Monotonic) -> Result<c_int, Errno> {
    result(&ask_about(fd, &Request::EmptyRead { peeked, entered }, OnSignal::Restart)?)
}

pub(crate) fn give_back(fd: c_int, call: &Descriptor) {
    let _ = exchange(&Request::GiveBack, [fd, call.raw()], OnExec::Close, OnSignal::Restart);
}

pub(crate) fn result(reply: &Reply) -> Result<c_int, Errno> {
    match reply {
        Reply::Done { result, .. } => c_int::try_from(*result).map_err(|_| Errno(libc::EPROTO)),
        Reply::Failed { errno } => Err(Errno(*errno)),
        Reply::Fill => Err(Errno(libc::EPROTO)),
    }
}

fn ask_about(fd: c_int, request: &Request, on_signal: OnSignal) -> Result<Reply, Errno> {
    let answer = exchange(request, [fd], OnExec::Close, on_signal).map_err(errno_of)?;
    Ok(answer.reply)
}

fn errno_of(failure: Failure) -> Errno {
    match failure {
        Failure::Absent => Errno(libc::ENOTCONN),
        Failure::Errno(errno) => errno,
    }
}

fn exchange<const N: usize>(
    request: &Request,
    attached: [c_int; N],
    on_exec: OnExec,
    on_signal: OnSignal,
) -> Result<Answer, Failure> {
    preserving_errno(|| {
        let connection = sent(request, attached, on_signal)?;
        receive(&connection, on_exec, on_signal)
    })
}

fn sent<const N: usize>(
    request: &Request,
    attached: [c_int; N],
    on_signal: OnSignal,
) -> Result<Descriptor, Failure> {
    let message = request.write();
    if message.len() > LONGEST_MESSAGE {
        return Err(Failure::Errno(Errno(libc::EMSGSIZE)));
    }
    let connection = connect(on_signal)?;
    send(&connection, &message, attached, on_signal)?;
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

fn service_path() -> OsString {
    // SAFETY: `getauxval` takes no pointer and has no preconditions. For a type
    // the kernel did not supply it returns 0.
    let privileged = unsafe { libc::getauxval(libc::AT_SECURE) } != 0;
    let named = if privileged { None } else { std::env::var_os(SOCKET_VARIABLE) };
    named.unwrap_or_else(|| SOCKET_PATH.into())
}

fn service_address() -> Result<(sockaddr_un, socklen_t), Failure> {
    let path = service_path();
    let path = path.as_bytes();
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
    let (address, length) = service_address()?;
    let fd = kernel::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0);
    if fd < 0 {
        return Err(Failure::Errno(Errno::last()));
    }
    let connection = Descriptor::new(fd);
    if on_signal == OnSignal::Blocked {
        bound_sending(&connection)?;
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
    Ok(connection)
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
    message: &[u8],
    attached: [c_int; N],
    on_signal: OnSignal,
) -> Result<(), Failure> {
    let mut buffer = iovec { iov_base: message.as_ptr().cast_mut().cast(), iov_len: message.len() };
    let mut rights = Rights::with_fds(attached);
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut header: msghdr = unsafe { mem::zeroed() };
    header.msg_iov = &raw mut buffer;
    header.msg_iovlen = 1;
    if N > 0 {
        rights.set_control_for_sending(&mut header);
    }
    // SAFETY: `header` names `message`, through `buffer`, and possibly
    // `rights`, each with its own length. All of them outlive the closure, and
    // `sendmsg` only reads them, so it does not matter that `message` is
    // borrowed immutably.
    let sent =
        || unsafe { kernel::sendmsg(connection.raw(), &raw const header, libc::MSG_NOSIGNAL) };
    if retry_on_eintr(on_signal, sent) < 0 {
        return Err(lost(Errno::last(), on_signal));
    }
    Ok(())
}

fn receive(
    connection: &Descriptor,
    on_exec: OnExec,
    on_signal: OnSignal,
) -> Result<Answer, Failure> {
    if on_signal == OnSignal::Blocked {
        until_answered(connection)?;
    }
    let length = waiting_length(connection, on_signal)?;
    if length <= SHORT_REPLY {
        receive_into(&mut [0; SHORT_REPLY], connection, on_exec, on_signal)
    } else if length <= LONGEST_MESSAGE {
        receive_into(&mut vec![0; length], connection, on_exec, on_signal)
    } else {
        Err(Failure::Errno(Errno(libc::EPROTO)))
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
    match length {
        0 => Err(Failure::Absent),
        length => usize::try_from(length).map_err(|_| lost(Errno::last(), on_signal)),
    }
}

fn receive_into(
    data: &mut [u8],
    connection: &Descriptor,
    on_exec: OnExec,
    on_signal: OnSignal,
) -> Result<Answer, Failure> {
    let mut buffer = iovec { iov_base: data.as_mut_ptr().cast(), iov_len: data.len() };
    let mut rights = Rights::new();
    // SAFETY: `msghdr` holds only integers and raw pointers, and all of them
    // may be zero or null.
    let mut header: msghdr = unsafe { mem::zeroed() };
    header.msg_iov = &raw mut buffer;
    header.msg_iovlen = 1;
    rights.set_control_for_receiving(&mut header);
    let flags = match on_exec {
        OnExec::Close => libc::MSG_CMSG_CLOEXEC,
        OnExec::Keep => 0,
    };
    // SAFETY: `header` names `data`, through `buffer`, with its own size, and
    // `rights`, with a length that is no greater than its size. We have
    // borrowed `data` mutably, and the others are locals that outlive the
    // closure.
    let received = retry_on_eintr(on_signal, || unsafe {
        kernel::recvmsg(connection.raw(), &raw mut header, flags)
    });
    let received = usize::try_from(received).map_err(|_| lost(Errno::last(), on_signal))?;
    let attached = rights.attached(&header);
    match Reply::read(&data[..received]) {
        Ok(reply) => Ok(Answer { reply, attached }),
        Err(_) => Err(Failure::Errno(Errno(libc::EPROTO))),
    }
}
