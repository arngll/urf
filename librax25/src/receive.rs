// SPDX-License-Identifier: ISC

use libc::{c_int, c_void, socklen_t, ssize_t, timespec};
use rax25_wire::{Kind, Monotonic};

use crate::errno::Errno;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

#[cfg(not(test))]
pub(crate) use shell::{read, recvfrom};

const NANOSECONDS_PER_SECOND: u64 = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Empty {
    Datagram,
    Ask { peeked: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Attached {
    Address,
    CallTaken,
    CallPeeked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TimeLeft {
    seconds: u64,
    nanoseconds: u64,
}

impl TimeLeft {
    fn is_none(self) -> bool {
        self.seconds == 0 && self.nanoseconds == 0
    }
}

fn check_name_length(name: *const c_void, length: socklen_t) -> Result<(), Errno> {
    if !name.is_null() && c_int::try_from(length).is_err() {
        return Err(Errno(libc::EINVAL));
    }
    Ok(())
}

fn read_nothing(asked: usize, received: ssize_t) -> bool {
    received == 0 && asked != 0
}

fn empty(kind: Kind, flags: c_int) -> Empty {
    match kind {
        Kind::Seqpacket | Kind::Stream => Empty::Ask { peeked: flags & libc::MSG_PEEK != 0 },
        Kind::Dgram | Kind::Raw | Kind::Packet => Empty::Datagram,
    }
}

fn attached(kind: Kind, flags: c_int) -> Attached {
    match kind {
        Kind::Seqpacket | Kind::Stream if flags & libc::MSG_PEEK != 0 => Attached::CallPeeked,
        Kind::Seqpacket | Kind::Stream => Attached::CallTaken,
        Kind::Dgram | Kind::Raw | Kind::Packet => Attached::Address,
    }
}

fn deadline(timeout: timespec, now: Monotonic) -> Result<Monotonic, Errno> {
    let nanoseconds = u64::try_from(timeout.tv_nsec).map_err(|_| Errno(libc::EINVAL))?;
    if timeout.tv_sec < 0 || nanoseconds >= NANOSECONDS_PER_SECOND {
        return Err(Errno(libc::EINVAL));
    }
    let wait = Monotonic::from_timespec(timeout.tv_sec, timeout.tv_nsec);
    Ok(Monotonic { nanoseconds: now.nanoseconds.saturating_add(wait.nanoseconds) })
}

fn time_left(deadline: Monotonic, now: Monotonic) -> TimeLeft {
    let left = deadline.nanoseconds.saturating_sub(now.nanoseconds);
    TimeLeft { seconds: left / NANOSECONDS_PER_SECOND, nanoseconds: left % NANOSECONDS_PER_SECOND }
}

fn flags_of_next(flags: c_int, received: c_int) -> c_int {
    let every_message = flags & !libc::MSG_WAITFORONE;
    if flags & libc::MSG_WAITFORONE != 0 && received > 0 {
        every_message | libc::MSG_DONTWAIT
    } else {
        every_message
    }
}

fn kept_for_next_call(errno: Errno) -> bool {
    errno != Errno(libc::EAGAIN)
}

fn found_no_message(errno: Errno) -> bool {
    matches!(errno, Errno(libc::EAGAIN | libc::ENOTCONN))
}

fn flags_for_caller(received: c_int, asked: c_int) -> c_int {
    let ours_alone = libc::MSG_CTRUNC | (libc::MSG_CMSG_CLOEXEC & !asked);
    received & !ours_alone
}
