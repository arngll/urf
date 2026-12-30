// SPDX-License-Identifier: ISC

use libc::{c_int, c_void, iovec, socklen_t};
use rax25_wire::{LONGEST_MESSAGE, ReplyHead};

use crate::errno::Errno;
use crate::memory;
use crate::service::{Answer, Failure, OnExec, Waited};
use crate::signal::Handler;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

#[cfg(not(test))]
pub(crate) use shell::{Address, bind, copy_out, read_address, socket};

pub(crate) const LONGEST_ADDRESS: usize = size_of::<libc::sockaddr_storage>();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterWaiting {
    Return(Result<c_int, Errno>),
    Fill(Handler),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unsent {
    Full,
    Interrupted,
    Failed(Errno),
}

fn on_exec(kind: c_int) -> OnExec {
    if kind & libc::SOCK_CLOEXEC != 0 { OnExec::Close } else { OnExec::Keep }
}

fn not_made(failure: Failure) -> Errno {
    match failure {
        Failure::Absent => Errno(libc::EAFNOSUPPORT),
        Failure::Errno(errno) => errno,
    }
}

fn after_waiting(waited: &Waited) -> AfterWaiting {
    match (waited.answer.reply, waited.interrupted_by) {
        (ReplyHead::Fill, Some(handler)) => AfterWaiting::Fill(handler),
        _ => AfterWaiting::Return(waited.answer.result()),
    }
}

fn after_placing(handler: Handler, placing: &Answer) -> Result<c_int, Errno> {
    match handler {
        Handler::Restarting => placing.result(),
        Handler::Interrupting => Err(Errno(libc::EINTR)),
    }
}

fn unsent(errno: Errno) -> Unsent {
    match errno {
        Errno(libc::EAGAIN) => Unsent::Full,
        Errno(libc::EINTR) => Unsent::Interrupted,
        errno => Unsent::Failed(errno),
    }
}

fn room(given: Option<socklen_t>) -> Result<usize, Errno> {
    let given = c_int::try_from(given.ok_or(Errno(libc::EFAULT))?);
    let room = given.map_err(|_| Errno(libc::EINVAL))?;
    Ok((room as usize).min(LONGEST_MESSAGE))
}

fn copied_length(data_length: usize, given: socklen_t) -> Result<usize, Errno> {
    let given = c_int::try_from(given).map_err(|_| Errno(libc::EINVAL))?;
    Ok(data_length.min(given as usize))
}

pub(crate) fn given_address(address: *const c_void, length: socklen_t) -> Result<iovec, Errno> {
    let length = length as usize;
    if length > LONGEST_ADDRESS {
        return Err(Errno(libc::EINVAL));
    }
    memory::given(address, length)
}

fn given_option(value: *const c_void, length: socklen_t) -> Result<iovec, Errno> {
    let length = c_int::try_from(length).map_err(|_| Errno(libc::EINVAL))?;
    memory::given(value, length as usize)
}
