// SPDX-License-Identifier: ISC

use std::mem::ManuallyDrop;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::fs::FileTypeExt;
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
    if std::fs::metadata(format!("/dev/fd/{number}"))?.file_type().is_socket() {
        Ok(())
    } else {
        Err(rustix::io::Errno::NOTSOCK.into())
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
