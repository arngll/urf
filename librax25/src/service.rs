// SPDX-License-Identifier: ISC

use std::mem::{self, offset_of};

use libc::{c_char, c_int, c_uint, sa_family_t, sockaddr_un, socklen_t};
use rax25_wire::{Head, LONGEST_MESSAGE, ReplyHead};

use crate::descriptor::Descriptor;
use crate::errno::Errno;
use crate::signal::Handler;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

#[cfg(not(test))]
pub(crate) use shell::{
    Rights, ask, ask_restarting, call_into, call_restarting, call_until_signaled,
    call_with_signals_blocked, empty_read, forward, give_back, pending_error, set_error,
};

pub(crate) const MOST_DATA_BUFFERS: usize = 16;
const PATH: usize = offset_of!(sockaddr_un, sun_path);
// SAFETY: `CMSG_LEN` only does arithmetic on its argument and uses no memory.
const RIGHTS: c_uint = unsafe { libc::CMSG_LEN(size_of::<c_int>() as c_uint) };
// SAFETY: `CMSG_LEN` only does arithmetic on its argument and uses no memory.
const CONTROL_HEADER: c_uint = unsafe { libc::CMSG_LEN(0) };
const SCM_PIDFD: c_int = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnExec {
    Close,
    Keep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnSignal {
    Interrupt,
    Restart,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    Absent,
    Errno(Errno),
}

pub(crate) struct Waited {
    pub(crate) answer: Answer,
    pub(crate) interrupted_by: Option<Handler>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub(crate) reply: ReplyHead,
    pub(crate) data_length: usize,
    pub(crate) attached: Option<Descriptor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Control {
    length: usize,
    level: c_int,
    kind: c_int,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attachment {
    Nothing,
    Descriptor,
    ProcessDescriptor,
}

impl OnSignal {
    fn repeats_after(self, errno: Errno) -> bool {
        self != Self::Interrupt && errno == Errno(libc::EINTR)
    }
}

impl Answer {
    fn read(head: &[u8; ReplyHead::LONGEST], length: usize) -> Result<Self, Failure> {
        let reply = ReplyHead::read(&head[..length.min(ReplyHead::LONGEST)])
            .map_err(|_| Failure::Errno(Errno(libc::EPROTO)))?;
        let data_length = match reply {
            ReplyHead::Done { .. } => length - ReplyHead::LONGEST,
            ReplyHead::Failed { .. } | ReplyHead::Fill => 0,
        };
        Ok(Self { reply, data_length, attached: None })
    }

    pub(crate) fn result(&self) -> Result<c_int, Errno> {
        match self.reply {
            ReplyHead::Done { result } => c_int::try_from(result).map_err(|_| Errno(libc::EPROTO)),
            ReplyHead::Failed { errno } => Err(Errno(errno)),
            ReplyHead::Fill => Err(Errno(libc::EPROTO)),
        }
    }

    pub(crate) fn descriptor(self) -> Result<Descriptor, Errno> {
        match self.reply {
            ReplyHead::Done { .. } => self.attached.ok_or(Errno(libc::EMFILE)),
            ReplyHead::Failed { errno } => Err(Errno(errno)),
            ReplyHead::Fill => Err(Errno(libc::EPROTO)),
        }
    }
}

impl Control {
    fn descriptors(&self) -> usize {
        if self.level != libc::SOL_SOCKET || self.kind != libc::SCM_RIGHTS {
            return 0;
        }
        self.length.saturating_sub(CONTROL_HEADER as usize) / size_of::<c_int>()
    }

    fn attachment(&self) -> Attachment {
        if self.length < RIGHTS as usize || self.level != libc::SOL_SOCKET {
            return Attachment::Nothing;
        }
        match self.kind {
            libc::SCM_RIGHTS => Attachment::Descriptor,
            SCM_PIDFD => Attachment::ProcessDescriptor,
            _ => Attachment::Nothing,
        }
    }
}

fn errno_of(failure: Failure) -> Errno {
    match failure {
        Failure::Absent => Errno(libc::ENOTCONN),
        Failure::Errno(errno) => errno,
    }
}

fn fits_in_a_message(head: &Head, data_length: usize) -> Result<(), Failure> {
    if data_length > LONGEST_MESSAGE - head.octets().len() {
        return Err(Failure::Errno(Errno(libc::EMSGSIZE)));
    }
    Ok(())
}

fn checked_reply_length(length: usize) -> Result<usize, Failure> {
    match length {
        0 => Err(Failure::Absent),
        1..=LONGEST_MESSAGE => Ok(length),
        _ => Err(Failure::Errno(Errno(libc::EPROTO))),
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

fn not_connected(errno: Errno, on_signal: OnSignal) -> Failure {
    match errno {
        Errno(libc::ENOENT | libc::ECONNREFUSED) => Failure::Absent,
        errno => lost(errno, on_signal),
    }
}

fn address_of(path: &[u8]) -> Result<(sockaddr_un, socklen_t), Failure> {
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
