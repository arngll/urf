// SPDX-License-Identifier: ISC

pub mod bus;
pub mod call;
pub mod forward;
pub mod sessions;
pub mod tty;

use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use hyper_util::rt::TokioIo;
use station_api::v1;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint, Uri};

pub const DESCRIPTOR: i32 = 3;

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

impl Error {
    pub fn fell_behind(&self) -> bool {
        matches!(self, Self::Status(status) if status.code() == tonic::Code::ResourceExhausted)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::EnumString)]
pub enum Protocol {
    #[strum(serialize = "AX.25")]
    Ax25,
    #[strum(serialize = "NET/ROM")]
    NetRom,
    #[strum(serialize = "ROSE")]
    Rose,
    #[strum(serialize = "telnet")]
    Telnet,
    #[strum(serialize = "ssh")]
    Ssh,
    #[strum(serialize = "http")]
    Http,
}

impl From<Protocol> for v1::Protocol {
    fn from(protocol: Protocol) -> Self {
        match protocol {
            Protocol::Ax25 => Self::Ax25,
            Protocol::NetRom => Self::Netrom,
            Protocol::Rose => Self::Rose,
            Protocol::Telnet => Self::Telnet,
            Protocol::Ssh => Self::Ssh,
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
            v1::Protocol::Netrom => Ok(Self::NetRom),
            v1::Protocol::Rose => Ok(Self::Rose),
            v1::Protocol::Telnet => Ok(Self::Telnet),
            v1::Protocol::Ssh => Ok(Self::Ssh),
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

    pub fn bus(&self) -> bus::Bus {
        bus::Bus::new(self.channel.clone())
    }

    pub fn calls(&self) -> call::Calls {
        call::Calls::new(self.channel.clone())
    }

    pub fn sessions(&self) -> sessions::Sessions {
        sessions::Sessions::new(self.channel.clone())
    }

    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }
}

#[cfg(test)]
mod tests;
