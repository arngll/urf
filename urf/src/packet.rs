// SPDX-License-Identifier: ISC

pub mod calls;
mod circuit;
mod control;
mod dialing;
mod endpoint;
mod handing;
#[cfg(feature = "kdl")]
pub mod identity;
pub mod link;
mod monitor;
mod protocols;
mod station;
pub mod status;
pub mod wire;

use std::sync::Arc;
use std::time::Duration;

use packet_api::v1;
use packet_api::v1::ErrorReason;
use packet_api::v1::packet_client::PacketClient;
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;
use tonic::{Code, Response, Status};

pub use circuit::{Circuit, Closed, Received, Unsent, Writer};
pub use control::Control;
pub use dialing::{Dialing, NotConnected, Step};
pub use endpoint::{Arrival, Endpoint, Rung};
pub use handing::{DescriptorSocket, Handed};
pub use monitor::Monitor;
pub use protocols::{Binds, Calls};

use crate::packet::calls::HandedCall;
use crate::packet::wire::Malformed;
use crate::retry::Backoff;
use crate::station::wire::{Client, Registered};
use protocols::{Line, Named};

const FIRST_WAIT: Duration = Duration::from_millis(100);
const LONGEST_WAIT: Duration = Duration::from_secs(5);
const FIRST_ATTACH: Duration = Duration::from_millis(100);
const LONGEST_ATTACH: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Gone {
    #[error("packetd has ended it")]
    Ended,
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
    #[error("{why}")]
    TooLong { largest: usize, why: String },
    #[error("packetd's answer does not parse: {0}")]
    Malformed(Malformed),
    #[error(transparent)]
    Gone(#[from] Gone),
}

impl From<Malformed> for Error {
    fn from(malformed: Malformed) -> Self {
        Self::Malformed(malformed)
    }
}

impl From<Status> for Error {
    fn from(status: Status) -> Self {
        match status::largest_packet(&status) {
            Some(largest) => Self::TooLong { largest, why: status.message().to_owned() },
            None => Self::Refused(status),
        }
    }
}

impl From<Error> for Gone {
    fn from(why: Error) -> Self {
        match why {
            Error::Refused(status) => Self::Refused(status.message().to_owned()),
            Error::TooLong { why, .. } => Self::Refused(why),
            Error::Malformed(why) => Self::Unreadable(why),
            Error::Gone(gone) => gone,
        }
    }
}

impl Error {
    pub fn reason(&self) -> Option<ErrorReason> {
        match self {
            Self::Refused(status) => status::reason(status),
            Self::TooLong { .. } => Some(ErrorReason::TooLong),
            Self::Malformed(_) | Self::Gone(_) => None,
        }
    }

    pub fn is_out_of_reach(&self) -> bool {
        match self {
            Self::Refused(status) => Fault::from(status) == Fault::Lost,
            Self::Gone(gone) => matches!(gone, Gone::OutOfReach(_)),
            Self::Malformed(_) | Self::TooLong { .. } => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Lost,
    Unregistered,
    Ended,
    Refused,
}

impl From<&Status> for Fault {
    fn from(status: &Status) -> Self {
        match status::reason(status) {
            Some(ErrorReason::NotRegistered | ErrorReason::StaleInstance) => Self::Unregistered,
            Some(ErrorReason::UnknownDescriptor | ErrorReason::Ended) => Self::Ended,
            Some(ErrorReason::Stopping) => Self::Lost,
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

#[derive(Debug, Clone)]
pub struct Registration {
    client: Client,
    generation: u64,
    over: CancellationToken,
}

impl Registration {
    async fn open(channel: &Channel, generation: u64) -> Result<(Self, Option<HandedCall>), Error> {
        let mut stream =
            PacketClient::new(channel.clone()).register(v1::RegisterRequest {}).await?.into_inner();
        let reply = stream.message().await?.ok_or_else(ended)?;
        let Registered { client, handed, .. } = reply.try_into()?;
        let over = CancellationToken::new();
        let held = over.clone();
        tokio::spawn(async move {
            let ended = async { while let Ok(Some(_)) = stream.message().await {} };
            held.run_until_cancelled(ended).await;
            held.cancel();
        });
        Ok((Self { client, generation, over }, handed))
    }

    pub fn over(&self) -> CancellationToken {
        self.over.clone()
    }
}

struct Inner {
    channel: Channel,
    current: watch::Sender<Registration>,
    renewal: Renewal,
}

enum Renewal {
    Allowed(Mutex<()>),
    Never,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.current.borrow().over.cancel();
    }
}

#[derive(Clone)]
pub struct Handle(Arc<Inner>);

impl Handle {
    pub async fn register(channel: Channel) -> Result<Self, Error> {
        Self::open(channel, Renewal::Allowed(Mutex::default())).await
    }

    pub async fn register_once(channel: Channel) -> Result<Self, Error> {
        Self::open(channel, Renewal::Never).await
    }

    async fn open(channel: Channel, renewal: Renewal) -> Result<Self, Error> {
        let (current, _) = Registration::open(&channel, 0).await?;
        Ok(Self::new(channel, current, renewal))
    }

    fn new(channel: Channel, current: Registration, renewal: Renewal) -> Self {
        Self(Arc::new(Inner { channel, current: watch::Sender::new(current), renewal }))
    }

    pub async fn attach(channel: Channel) -> Self {
        Backoff::doubling(FIRST_ATTACH, LONGEST_ATTACH)
            .until_ok("packetd is out of reach", || Self::register(channel.clone()))
            .await
    }

    pub fn registration(&self) -> watch::Receiver<Registration> {
        self.0.current.subscribe()
    }

    fn held(&self) -> Held {
        Held { handle: self.clone(), registration: self.0.current.borrow().clone() }
    }

    async fn renew(&self, stale: &Registration) -> Result<(), Error> {
        let Renewal::Allowed(renewing) = &self.0.renewal else { return Err(Gone::Ended.into()) };
        let _renewing = renewing.lock().await;
        if self.0.current.borrow().generation != stale.generation {
            return Ok(());
        }
        stale.over.cancel();
        let (anew, _) = Registration::open(&self.0.channel, stale.generation + 1).await?;
        ::log::warn!("packetd ended this client's registration; registered anew");
        self.0.current.send_replace(anew);
        Ok(())
    }

    async fn ask<T, F, Fut>(&self, call: F) -> Result<(Held, T), Error>
    where
        F: Fn(Line) -> Fut,
        Fut: Future<Output = Result<Response<T>, Status>>,
    {
        let held = self.held();
        match held.request(&call).await {
            Ok(reply) => Ok((held, reply)),
            Err(status) if Fault::from(&status) == Fault::Unregistered => {
                self.renew(&held.registration).await?;
                let held = self.held();
                let reply = held.request(&call).await?;
                Ok((held, reply))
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

    async fn request<T, F, Fut>(&self, call: F) -> Result<T, Status>
    where
        F: FnOnce(Line) -> Fut,
        Fut: Future<Output = Result<Response<T>, Status>>,
    {
        if self.registration.over.is_cancelled() {
            return Err(status::refused(ErrorReason::NotRegistered, "the registration is over"));
        }
        Ok(call(self.line()).await?.into_inner())
    }

    async fn ask<T, F, Fut>(&self, call: F) -> Result<T, Error>
    where
        F: FnOnce(Line) -> Fut,
        Fut: Future<Output = Result<Response<T>, Status>>,
    {
        self.request(call).await.map_err(gone)
    }
}

fn over(why: Error) -> Error {
    match why {
        Error::Refused(status) => gone(status),
        why => why,
    }
}

fn gone(status: Status) -> Error {
    match Fault::from(&status) {
        Fault::Lost => Gone::OutOfReach(status.message().to_owned()).into(),
        Fault::Unregistered | Fault::Ended => Gone::Ended.into(),
        Fault::Refused => status.into(),
    }
}

#[cfg(all(feature = "full", any(test, feature = "test-util")))]
pub mod double;
#[cfg(test)]
mod tests;
