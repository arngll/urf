// SPDX-License-Identifier: ISC

//! The client of aprsd, over gRPC.

use tonic::transport::Channel;
use tonic::{Code, Status};

use crate::Station;
use aprs_api as pb;
use aprs_api::aprs_client::AprsClient;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The daemon could not be reached, or stopped answering.
    #[error("the APRS daemon is gone")]
    Gone,
    #[error("the APRS daemon is configured to receive only")]
    ReceiveOnly,
    #[error("the APRS daemon refused: {0}")]
    Refused(String),
}

impl From<Status> for Error {
    fn from(status: Status) -> Self {
        let transport_failed = std::error::Error::source(&status).is_some();
        if transport_failed {
            return Self::Gone;
        }
        match status.code() {
            Code::Unavailable => Self::Gone,
            Code::FailedPrecondition => Self::ReceiveOnly,
            _ => Self::Refused(status.message().to_owned()),
        }
    }
}

/// A client of aprsd, at the address where it serves.
#[derive(Clone)]
pub struct Client {
    inner: AprsClient<Channel>,
}

fn readable(record: pb::StationRecord) -> Option<Station> {
    Station::try_from(record).inspect_err(|e| log::warn!("APRS daemon: {e}")).ok()
}

impl Client {
    /// A client of the daemon at `address`: `unix:/path`, or the URL
    /// of its TCP listener.  The connection is made on the first call.
    pub fn connect(address: &urf::dial::Address) -> Self {
        Self { inner: AprsClient::new(urf::dial::dial_lazy(address)) }
    }

    /// Every station heard, most recently heard first.
    pub async fn stations(&self) -> Result<Vec<Station>, Error> {
        let reply = self.inner.clone().stations(pb::StationsRequest {}).await?;
        Ok(reply.into_inner().stations.into_iter().filter_map(readable).collect())
    }

    pub async fn station(&self, call: &str) -> Result<Option<Station>, Error> {
        let reply =
            self.inner.clone().station(pb::StationRequest { call: call.to_owned() }).await?;
        Ok(reply.into_inner().station.and_then(readable))
    }

    pub async fn messages_pending(&self) -> Result<usize, Error> {
        let reply = self.inner.clone().messages_pending(pb::MessagesPendingRequest {}).await?;
        Ok(usize::try_from(reply.into_inner().pending).unwrap_or(usize::MAX))
    }

    /// Queue an APRS message to `addressee` and return its message number.
    pub async fn send_message(
        &self,
        addressee: String,
        text: impl AsRef<[u8]>,
    ) -> Result<String, Error> {
        let request = pb::SendMessageRequest { addressee, text: text.as_ref().to_vec() };
        let reply = self.inner.clone().send_message(request).await?;
        Ok(reply.into_inner().number)
    }

    pub async fn kill_object(&self, name: impl AsRef<[u8]>) -> Result<bool, Error> {
        let request = pb::KillObjectRequest { name: name.as_ref().to_vec() };
        let reply = self.inner.clone().kill_object(request).await?;
        Ok(reply.into_inner().killed)
    }
}

#[cfg(test)]
mod tests;
