// SPDX-License-Identifier: ISC

use std::io;
use std::os::fd::OwnedFd;
use std::process::Stdio;

use tokio::net::UnixStream;
use tokio::process::Command;

use super::pty::{self, Master, Window};
use super::transport::pump_resized;
use super::{Circuit, Gathering, Pumped};
use crate::circuit::Size;

pub struct Attachment {
    pub ours: Attached,
    pub program: End,
}

pub enum Attached {
    Socket(UnixStream),
    Terminal { master: Master, window: Window },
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
        let window = master.window()?;
        Ok(Self { ours: Attached::Terminal { master, window }, program: End::Terminal(slave) })
    }
}

impl Attached {
    pub fn resize(&self, size: Size) -> io::Result<()> {
        match self {
            Self::Socket(_) => Ok(()),
            Self::Terminal { window, .. } => window.resize(size),
        }
    }

    pub fn pump(self, circuit: Circuit) -> Pumped {
        self.pump_with(circuit, None)
    }

    pub fn pump_gathered(self, circuit: Circuit, gathering: Gathering) -> Pumped {
        self.pump_with(circuit, Some(gathering))
    }

    fn pump_with(self, circuit: Circuit, gathering: Option<Gathering>) -> Pumped {
        match self {
            Self::Socket(socket) => pump_resized(circuit, socket, gathering, |_| {}),
            Self::Terminal { master, window } => {
                pump_resized(circuit, master, gathering, move |size| {
                    if let Err(e) = window.resize(size) {
                        log::debug!("a terminal keeps its size: {e}");
                    }
                })
            }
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
