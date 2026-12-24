// SPDX-License-Identifier: ISC

pub mod call;
pub mod conference;
pub(crate) mod descriptors;
pub mod forward;
pub mod lookup;
pub mod sessions;
pub mod tty;

use std::os::fd::{FromRawFd, OwnedFd};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use station_api::v1;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint};

use crate::transport::Protocol;

static TAKEN: AtomicBool = AtomicBool::new(false);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the station socket was taken already")]
    Taken,
    #[error("descriptor {station} is not a socket: {0}", station = descriptors::STATION)]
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
        Self::over(inherited_descriptor()?).await
    }

    pub async fn over(fd: OwnedFd) -> Result<Self, Error> {
        let stream = std::os::unix::net::UnixStream::from(fd);
        stream.peer_addr().map_err(Error::NotASocket)?;
        stream.set_nonblocking(true).map_err(Error::NotASocket)?;
        let stream = UnixStream::from_std(stream).map_err(Error::NotASocket)?;
        let channel = Endpoint::from_static("http://station.socket")
            .connect_with_connector(crate::dial::once(stream))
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

pub(crate) fn inherited_descriptor() -> Result<OwnedFd, Error> {
    if TAKEN.swap(true, Ordering::SeqCst) {
        return Err(Error::Taken);
    }
    // SAFETY: We rely on the program having been started with the station
    // socket as descriptor 3, which is how stationd starts one. Nothing
    // here establishes that 3 is open, or that nothing else in the program
    // owns it. `TAKEN` keeps us from making a second `OwnedFd` for it.
    Ok(unsafe { OwnedFd::from_raw_fd(descriptors::STATION) })
}

pub fn pass(socket: OwnedFd, command: &mut Command) -> std::io::Result<()> {
    descriptors::pass([(descriptors::STATION, socket)], command)
}

#[cfg(test)]
mod properties;
#[cfg(test)]
mod tests;
