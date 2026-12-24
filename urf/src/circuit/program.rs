// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::OwnedFd;
use std::process::Stdio;

use tokio::net::UnixStream;
use tokio::process::Command;

use super::pty::{self, Master};
use super::{Circuit, Pumped, pump};

pub struct Attachment {
    pub ours: Attached,
    pub program: End,
}

pub enum Attached {
    Socket(UnixStream),
    Terminal(Master),
}

pub enum End {
    Socket(OwnedFd),
    Terminal(OwnedFd),
}

impl Attachment {
    pub fn socket() -> io::Result<Self> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        Ok(Self {
            ours: Attached::Socket(UnixStream::from_std(ours)?),
            program: End::Socket(theirs.into()),
        })
    }

    pub fn terminal(settings: pty::Settings) -> io::Result<Self> {
        let (master, slave) = pty::open(settings)?;
        Ok(Self { ours: Attached::Terminal(master), program: End::Terminal(slave) })
    }
}

impl Attached {
    pub fn pump(self, circuit: Circuit) -> Pumped {
        match self {
            Self::Socket(socket) => pump(circuit, socket),
            Self::Terminal(master) => pump(circuit, master),
        }
    }
}

impl End {
    pub fn attach(self, command: &mut Command) -> io::Result<()> {
        match self {
            Self::Socket(socket) => stdio(command, socket),
            Self::Terminal(slave) => {
                stdio(command, slave)?;
                // SAFETY: `take_terminal` runs in the child between `fork` and
                // `exec`, so it may make only calls that are safe in a signal
                // handler. It makes system calls through rustix and allocates
                // nothing.
                unsafe {
                    command.pre_exec(take_terminal);
                }
                Ok(())
            }
        }
    }
}

fn stdio(command: &mut Command, fd: OwnedFd) -> io::Result<()> {
    command
        .stdin(Stdio::from(fd.try_clone()?))
        .stdout(Stdio::from(fd.try_clone()?))
        .stderr(Stdio::from(fd));
    Ok(())
}

fn take_terminal() -> io::Result<()> {
    rustix::process::setsid()?;
    // SAFETY: Descriptor 0 is open. `End::attach` gives the command a standard
    // input, and that is in place before `take_terminal` runs. The borrow ends
    // with this statement.
    rustix::process::ioctl_tiocsctty(unsafe { rustix::fd::BorrowedFd::borrow_raw(0) })?;
    Ok(())
}

#[cfg(test)]
mod tests;
