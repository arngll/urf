// SPDX-License-Identifier: ISC

mod circuit;
mod dialing;
mod endpoint;
#[cfg(feature = "kdl")]
pub mod identity;
mod log;
mod monitor;
mod protocols;
mod station;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use packet_api::v1;
use packet_api::v1::ErrorReason;
use packet_api::v1::packet_client::PacketClient;
use tokio::sync::{Mutex, watch};
use tokio::time::Instant;
use tonic::transport::Channel;
use tonic::{Code, Response, Status};

pub use circuit::{Circuit, Closed, Received, Unsent, Writer};
pub use dialing::{Dialing, NotConnected, Step};
pub use endpoint::{Arrival, Endpoint, Rung};
pub use monitor::Monitor;
pub use protocols::{Binds, Calls};

use crate::retry::Backoff;
use crate::wire::calls::RequestId;
use crate::wire::station::{Client, Registered};
use crate::wire::{Malformed, status};
use protocols::{Line, Named};

const FIRST_WAIT: Duration = Duration::from_millis(100);
const LONGEST_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Gone {
    #[error("packetd no longer knows it")]
    Forgotten,
    #[error("packetd is out of reach: {0}")]
    OutOfReach(String),
    #[error("packetd refused what was written: {0}")]
    Refused(String),
    #[error("packetd's answer does not parse: {0}")]
    Unreadable(Malformed),
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("{}", .0.message())]
    Refused(Status),
    #[error("packetd's answer does not parse: {0}")]
    Malformed(#[from] Malformed),
    #[error(transparent)]
    Gone(#[from] Gone),
}

impl From<Status> for Error {
    fn from(status: Status) -> Self {
        Self::Refused(status)
    }
}

impl From<Error> for Gone {
    fn from(why: Error) -> Self {
        match why {
            Error::Refused(status) => Self::Refused(status.message().to_owned()),
            Error::Malformed(why) => Self::Unreadable(why),
            Error::Gone(gone) => gone,
        }
    }
}

impl Error {
    pub fn reason(&self) -> Option<ErrorReason> {
        match self {
            Self::Refused(status) => status::reason(status),
            Self::Malformed(_) | Self::Gone(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Lost,
    Unregistered,
    Forgotten,
    Refused,
}

impl From<&Status> for Fault {
    fn from(status: &Status) -> Self {
        match status::reason(status) {
            Some(ErrorReason::NotRegistered | ErrorReason::StaleInstance) => Self::Unregistered,
            Some(ErrorReason::UnknownDescriptor | ErrorReason::Forgotten) => Self::Forgotten,
            Some(ErrorReason::Stopping | ErrorReason::Replaced) => Self::Lost,
            Some(_) => Self::Refused,
            None => match status.code() {
                Code::Unavailable
                | Code::Unknown
                | Code::Cancelled
                | Code::Internal
                | Code::DeadlineExceeded => Self::Lost,
                _ => Self::Refused,
            },
        }
    }
}

fn ended() -> Status {
    Status::unavailable("the stream ended")
}

fn retrying() -> Backoff {
    Backoff::doubling(FIRST_WAIT, LONGEST_WAIT)
}

struct Patience {
    backoff: Backoff,
    grace: Duration,
    since: Option<Instant>,
}

impl Patience {
    async fn wait(&mut self, why: &Status) -> Result<(), Gone> {
        let since = *self.since.get_or_insert_with(Instant::now);
        let left = self.grace.saturating_sub(since.elapsed());
        if left.is_zero() {
            return Err(Gone::OutOfReach(why.message().to_owned()));
        }
        tokio::time::sleep(self.backoff.wait().min(left)).await;
        Ok(())
    }

    fn answered(&mut self) {
        self.since = None;
        self.backoff.reset();
    }
}

#[derive(Debug, Clone)]
pub struct Registration {
    client: Client,
    grace: Duration,
    generation: u64,
}

impl Registration {
    fn new(registered: Registered, generation: u64) -> Self {
        Self { client: registered.client, grace: registered.grace, generation }
    }
}

struct Inner {
    channel: Channel,
    current: watch::Sender<Registration>,
    renewing: Mutex<()>,
    dialed: AtomicU64,
}

#[derive(Clone)]
pub struct Handle(Arc<Inner>);

async fn registered(channel: &Channel) -> Result<Registered, Error> {
    let reply = PacketClient::new(channel.clone())
        .register(v1::RegisterRequest { resume: None })
        .await?
        .into_inner();
    Ok(Registered::try_from(reply)?)
}

impl Handle {
    pub async fn register(channel: Channel) -> Result<Self, Error> {
        let current = Registration::new(registered(&channel).await?, 0);
        Ok(Self(Arc::new(Inner {
            channel,
            current: watch::Sender::new(current),
            renewing: Mutex::default(),
            dialed: AtomicU64::default(),
        })))
    }

    pub fn registration(&self) -> watch::Receiver<Registration> {
        self.0.current.subscribe()
    }

    pub async fn unregister(&self) -> Result<(), Error> {
        self.ask(|line| async move {
            PacketClient::new(line).unregister(v1::UnregisterRequest {}).await
        })
        .await?;
        Ok(())
    }

    fn held(&self) -> Held {
        Held { handle: self.clone(), registration: self.0.current.borrow().clone() }
    }

    fn request_id(&self) -> RequestId {
        RequestId::from(self.0.dialed.fetch_add(1, Ordering::Relaxed))
    }

    async fn renew(&self, stale: &Registration) -> Result<(), Error> {
        let _renewing = self.0.renewing.lock().await;
        if self.0.current.borrow().generation != stale.generation {
            return Ok(());
        }
        let anew = Registration::new(registered(&self.0.channel).await?, stale.generation + 1);
        ::log::warn!("packetd restarted or forgot this client; registered anew");
        self.0.current.send_replace(anew);
        Ok(())
    }

    async fn ask<T, F, Fut>(&self, call: F) -> Result<(Held, T), Error>
    where
        F: Fn(Line) -> Fut,
        Fut: Future<Output = Result<Response<T>, Status>>,
    {
        let held = self.held();
        match call(held.line()).await {
            Ok(reply) => Ok((held, reply.into_inner())),
            Err(status) if Fault::from(&status) == Fault::Unregistered => {
                self.renew(&held.registration).await?;
                let held = self.held();
                let reply = call(held.line()).await?;
                Ok((held, reply.into_inner()))
            }
            Err(status) => Err(status.into()),
        }
    }
}

#[derive(Clone)]
struct Held {
    handle: Handle,
    registration: Registration,
}

impl Held {
    fn line(&self) -> Line {
        let named = Named::new(self.registration.client.clone());
        Line::new(self.handle.0.channel.clone(), named)
    }

    fn patience(&self) -> Patience {
        Patience { backoff: retrying(), grace: self.registration.grace, since: None }
    }

    async fn overcome(&self, status: Status, patience: &mut Patience) -> Result<(), Error> {
        match Fault::from(&status) {
            Fault::Lost => Ok(patience.wait(&status).await?),
            Fault::Unregistered => {
                if let Err(why) = self.handle.renew(&self.registration).await {
                    ::log::debug!("registering anew: {why}");
                }
                Err(Gone::Forgotten.into())
            }
            Fault::Forgotten => Err(Gone::Forgotten.into()),
            Fault::Refused => Err(status.into()),
        }
    }

    async fn persist<T, F, Fut>(&self, patience: &mut Patience, call: F) -> Result<T, Error>
    where
        F: Fn(Line) -> Fut,
        Fut: Future<Output = Result<Response<T>, Status>>,
    {
        loop {
            match call(self.line()).await {
                Ok(reply) => {
                    patience.answered();
                    return Ok(reply.into_inner());
                }
                Err(status) => self.overcome(status, patience).await?,
            }
        }
    }
}

#[cfg(all(feature = "full", any(test, feature = "test-util")))]
pub mod double;
#[cfg(test)]
mod tests;
