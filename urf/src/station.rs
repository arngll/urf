// SPDX-License-Identifier: ISC

pub mod call;
pub mod conference;
pub mod forward;
pub mod lookup;
pub mod sessions;
pub mod tty;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use hyper_util::rt::TokioIo;
use station_api::v1;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint, Uri};

use crate::transport::Protocol;

const DESCRIPTOR: i32 = 3;

static TAKEN: AtomicBool = AtomicBool::new(false);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the station socket was taken already")]
    Taken,
    #[error("descriptor {DESCRIPTOR} is not a socket: {0}")]
    NotASocket(std::io::Error),
    #[error("the station socket: {0}")]
    Transport(#[from] tonic::transport::Error),
    #[error("stationd: {0}")]
    Status(#[from] tonic::Status),
    #[error("stationd sent a malformed {0}")]
    Malformed(&'static str),
}

impl From<Protocol> for v1::Protocol {
    fn from(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Ax25 => Self::Ax25,
            Protocol::Netrom => Self::Netrom,
            Protocol::Rose => Self::Rose,
            Protocol::Telnet => Self::Telnet,
            Protocol::Ssh => Self::Ssh,
            Protocol::Sftp => Self::Sftp,
            Protocol::Http => Self::Http,
        }
    }
}

impl TryFrom<v1::Protocol> for Protocol {
    type Error = Error;

    fn try_from(protocol: v1::Protocol) -> Result<Self, Error> {
        match protocol {
            v1::Protocol::Unspecified => Err(Error::Malformed("protocol")),
            v1::Protocol::Ax25 => Ok(Self::Ax25),
            v1::Protocol::Netrom => Ok(Self::Netrom),
            v1::Protocol::Rose => Ok(Self::Rose),
            v1::Protocol::Telnet => Ok(Self::Telnet),
            v1::Protocol::Ssh => Ok(Self::Ssh),
            v1::Protocol::Sftp => Ok(Self::Sftp),
            v1::Protocol::Http => Ok(Self::Http),
        }
    }
}

#[derive(Clone)]
pub struct Socket {
    channel: Channel,
}

impl Socket {
    pub async fn inherited() -> Result<Self, Error> {
        if TAKEN.swap(true, Ordering::SeqCst) {
            return Err(Error::Taken);
        }
        // SAFETY: We rely on the program having been started with the station
        // socket as descriptor 3, which is how stationd starts one. Nothing
        // here establishes that 3 is open, or that nothing else in the program
        // owns it. `TAKEN` keeps us from making a second `OwnedFd` for it.
        let fd = unsafe { OwnedFd::from_raw_fd(DESCRIPTOR) };
        Self::over(fd).await
    }

    pub async fn over(fd: OwnedFd) -> Result<Self, Error> {
        let stream = std::os::unix::net::UnixStream::from(fd);
        stream.peer_addr().map_err(Error::NotASocket)?;
        stream.set_nonblocking(true).map_err(Error::NotASocket)?;
        let stream = UnixStream::from_std(stream).map_err(Error::NotASocket)?;
        let once = Arc::new(Mutex::new(Some(stream)));
        let connector = tower::service_fn(move |_: Uri| {
            let stream = once.lock().ok().and_then(|mut slot| slot.take());
            async move {
                stream
                    .map(TokioIo::new)
                    .ok_or_else(|| std::io::Error::other("the station socket connects once"))
            }
        });
        let channel = Endpoint::from_static("http://station.socket")
            .connect_with_connector(connector)
            .await?;
        Ok(Self { channel })
    }

    pub fn tty(&self) -> tty::Tty {
        tty::Tty::new(self.channel.clone())
    }

    pub fn conferences(&self) -> conference::Conferences {
        conference::Conferences::new(self.channel.clone())
    }

    pub fn calls(&self) -> call::Calls {
        call::Calls::new(self.channel.clone())
    }

    pub fn lookup(&self) -> lookup::Lookup {
        lookup::Lookup::new(self.channel.clone())
    }

    pub fn sessions(&self) -> sessions::Sessions {
        sessions::Sessions::new(self.channel.clone())
    }

    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }
}

pub fn pass(socket: OwnedFd, command: &mut Command) -> std::io::Result<()> {
    let socket = if socket.as_raw_fd() == DESCRIPTOR {
        socket
    } else {
        rustix::io::fcntl_dupfd_cloexec(&socket, DESCRIPTOR)?
    };
    // SAFETY: The closure runs in the child between `fork` and `exec`, so it
    // may make only calls that are safe in a signal handler. `inherit` makes
    // system calls through rustix and allocates nothing.
    unsafe {
        command.pre_exec(move || inherit(&socket));
    }
    Ok(())
}

fn inherit(socket: &OwnedFd) -> std::io::Result<()> {
    if socket.as_raw_fd() == DESCRIPTOR {
        return Ok(rustix::io::fcntl_setfd(socket, rustix::io::FdFlags::empty())?);
    }
    let mut inherited = rustix::io::fcntl_dupfd_cloexec(socket, DESCRIPTOR)?;
    if inherited.as_raw_fd() != DESCRIPTOR {
        // SAFETY: Descriptor 3 is open, because `fcntl_dupfd_cloexec` returns
        // the lowest free descriptor from 3 up and it returned a higher one. We
        // are in the child, between `fork` and `exec`, so the code that owns 3
        // in the parent does not run here, and this `OwnedFd` is the only one
        // in use for the child's copy of it.
        inherited = unsafe { OwnedFd::from_raw_fd(DESCRIPTOR) };
        rustix::io::dup2(socket, &mut inherited)?;
    }
    rustix::io::fcntl_setfd(&inherited, rustix::io::FdFlags::empty())?;
    std::mem::forget(inherited);
    Ok(())
}

#[cfg(test)]
mod properties;
#[cfg(test)]
mod tests;
