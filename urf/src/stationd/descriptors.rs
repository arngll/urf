// SPDX-License-Identifier: ISC

use std::mem::ManuallyDrop;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;

pub(crate) const STATION: i32 = 3;
pub(crate) const LISTENER: i32 = 4;
pub(crate) const PASSED: i32 = 5;
const FIRST_FREE: i32 = 6;

struct Passed {
    number: i32,
    socket: OwnedFd,
    _reserved: OwnedFd,
}

pub(crate) fn check(number: i32) -> std::io::Result<()> {
    let mut kind: libc::c_int = 0;
    let mut length = size_of_val(&kind) as libc::socklen_t;
    // SAFETY: `SO_TYPE` gives an `int`. `kind` is one, and `length` says how
    // large it is. The kernel answers with an error if `number` is not open or
    // is not a socket.
    let read = unsafe {
        libc::getsockopt(
            number,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&raw mut kind).cast(),
            &raw mut length,
        )
    };
    match read {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

pub(crate) fn keep(inherited: &impl AsFd) -> std::io::Result<()> {
    Ok(rustix::io::fcntl_setfd(inherited, rustix::io::FdFlags::CLOEXEC)?)
}

pub(crate) fn pass(
    sockets: impl IntoIterator<Item = (i32, OwnedFd)>,
    command: &mut Command,
) -> std::io::Result<()> {
    let passed = sockets
        .into_iter()
        .map(|(number, socket)| {
            let reserved = rustix::io::fcntl_dupfd_cloexec(&socket, number)?;
            let socket = rustix::io::fcntl_dupfd_cloexec(&socket, FIRST_FREE)?;
            Ok(Passed { number, socket, _reserved: reserved })
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    // SAFETY: The closure runs in the child between `fork` and `exec`, so it
    // may make only calls that are safe in a signal handler. `renumber` makes
    // one system call through rustix, and neither it nor the iteration
    // allocates.
    unsafe {
        command.pre_exec(move || passed.iter().try_for_each(renumber));
    }
    Ok(())
}

fn renumber(passed: &Passed) -> std::io::Result<()> {
    // SAFETY: The descriptor is open, because `pass` duplicated a socket onto
    // the lowest free number from `passed.number` up, which leaves
    // `passed.number` in use, and the child has the parent's descriptors. The
    // code that owns it in the parent does not run in the child, and
    // `ManuallyDrop` keeps us from closing it.
    let mut number = ManuallyDrop::new(unsafe { OwnedFd::from_raw_fd(passed.number) });
    Ok(rustix::io::dup2(&passed.socket, &mut number)?)
}
