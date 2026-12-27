// SPDX-License-Identifier: ISC

pub(crate) mod descriptors;
pub mod heard;
pub mod lookup;
pub mod open_files;
pub mod packetd_client;
pub mod started;
pub mod variables;

use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::Timestamp;
use station_api::v1;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint};

use crate::station::wire::Client;

static TAKEN: AtomicBool = AtomicBool::new(false);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the station socket was taken already")]
    Taken,
    #[error("descriptor {station} is not a socket: {0}", station = descriptors::STATION)]
    NotASocket(std::io::Error),
    #[error("cannot watch the station socket: {0}")]
    Watch(std::io::Error),
    #[error("the station socket: {0}")]
    Transport(#[from] tonic::transport::Error),
    #[error("stationd: {0}")]
    Status(#[from] tonic::Status),
    #[error("stationd: {0}")]
    Call(#[from] crate::calls::Error),
    #[error("stationd sent a malformed {0}")]
    Malformed(&'static str),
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

    pub fn lookup(&self) -> lookup::Lookup {
        lookup::Lookup::new(self.channel.clone())
    }

    pub async fn started(&self) -> Result<Timestamp, Error> {
        let mut client = v1::station_client::StationClient::new(self.channel.clone());
        started::read(&client.started(v1::StartedRequest {}).await?.into_inner())
    }

    pub async fn packetd_client(&self) -> Result<Option<Client>, Error> {
        let mut client = v1::station_client::StationClient::new(self.channel.clone());
        let reply = client.packetd_client(v1::PacketdClientRequest {}).await?;
        packetd_client::read(reply.into_inner())
    }

    pub fn channel(&self) -> Channel {
        self.channel.clone()
    }
}

pub(crate) fn inherited_descriptor() -> Result<OwnedFd, Error> {
    descriptors::check(descriptors::STATION).map_err(Error::NotASocket)?;
    if TAKEN.swap(true, Ordering::SeqCst) {
        return Err(Error::Taken);
    }
    // SAFETY: We rely on the program having been started with the station
    // socket as descriptor 3, which is how stationd starts one. Nothing
    // here establishes that 3 is open, or that nothing else in the program
    // owns it. `TAKEN` keeps us from making a second `OwnedFd` for it.
    let station = unsafe { OwnedFd::from_raw_fd(descriptors::STATION) };
    descriptors::keep(&station).map_err(Error::NotASocket)?;
    Ok(station)
}

pub fn handed_connection() -> std::io::Result<OwnedFd> {
    let connection = std::io::stdin().as_fd().try_clone_to_owned()?;
    rustix::stdio::dup2_stdin(std::fs::File::open("/dev/null")?)?;
    Ok(connection)
}

pub fn pass(socket: OwnedFd, command: &mut Command) -> std::io::Result<()> {
    descriptors::pass([(descriptors::STATION, socket)], command)
}

#[cfg(test)]
mod properties;
#[cfg(any(test, feature = "test-util"))]
pub mod testing;
#[cfg(test)]
mod tests;
