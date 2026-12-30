// SPDX-License-Identifier: ISC

use libc::c_int;
use rax25_wire::Kind;

use crate::errno::Errno;
use crate::service::Answer;

#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

const FLAGS: c_int = libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;

fn check_flags_and_kind(flags: c_int, kind: Kind) -> Result<(), Errno> {
    if flags & !FLAGS != 0 {
        return Err(Errno(libc::EINVAL));
    }
    match kind {
        Kind::Seqpacket | Kind::Stream => Ok(()),
        Kind::Dgram | Kind::Raw | Kind::Packet => Err(Errno(libc::EOPNOTSUPP)),
    }
}

fn check_listening(answer: &Answer, accepts: c_int) -> Result<(), Errno> {
    answer.result()?;
    if answer.data_length != size_of::<c_int>() {
        return Err(Errno(libc::EPROTO));
    }
    if accepts == 0 { Err(Errno(libc::EINVAL)) } else { Ok(()) }
}

fn receive_flags(flags: c_int) -> c_int {
    if flags & libc::SOCK_CLOEXEC != 0 { libc::MSG_CMSG_CLOEXEC } else { 0 }
}
