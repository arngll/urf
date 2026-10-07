// SPDX-License-Identifier: ISC

//! noded's side of the daemon: the four questions the engine's handle
//! answers, asked over gRPC.

use tonic::transport::Channel;

use crate::pb;
use crate::pb::aprs_client::AprsClient;
use crate::station::Station;

/// The daemon could not be reached, or stopped answering.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the APRS daemon is gone")]
pub struct Gone;

/// A client of a aprsd at the address it serves.
#[derive(Clone)]
pub struct Client {
    inner: AprsClient<Channel>,
}

impl Client {
    /// A client of the daemon at `address`: `unix:/path`, or the URL
    /// of its TCP listener.  The connection is made on the first call.
    pub fn connect(address: &str) -> Result<Self, tonic::transport::Error> {
        let channel = match address.strip_prefix("unix:") {
            Some(path) => {
                let path = std::path::PathBuf::from(path);
                tonic::transport::Endpoint::from_static("http://unix.socket")
                    .connect_with_connector_lazy(tower::service_fn(
                        move |_: tonic::transport::Uri| {
                            let path = path.clone();
                            async move {
                                tokio::net::UnixStream::connect(path)
                                    .await
                                    .map(hyper_util::rt::TokioIo::new)
                            }
                        },
                    ))
            }
            None => tonic::transport::Endpoint::from_shared(address.to_owned())?.connect_lazy(),
        };
        Ok(Self { inner: AprsClient::new(channel) })
    }

    /// Every station heard, the most recently heard first.
    pub async fn stations(&self) -> Result<Vec<Station>, Gone> {
        let reply = self.inner.clone().stations(pb::StationsRequest {}).await.map_err(|_| Gone)?;
        Ok(reply.into_inner().stations.into_iter().map(Station::from).collect())
    }

    pub async fn station(&self, call: &str) -> Result<Option<Station>, Gone> {
        let reply = self
            .inner
            .clone()
            .station(pb::StationRequest { call: call.to_owned() })
            .await
            .map_err(|_| Gone)?;
        Ok(reply.into_inner().station.map(Station::from))
    }

    pub async fn messages_pending(&self) -> Result<usize, Gone> {
        let reply = self
            .inner
            .clone()
            .messages_pending(pb::MessagesPendingRequest {})
            .await
            .map_err(|_| Gone)?;
        Ok(usize::try_from(reply.into_inner().pending).unwrap_or(usize::MAX))
    }

    /// Queue an APRS message to `addressee`; the number it goes out with.
    pub async fn send_message(&self, addressee: String, text: String) -> Result<String, Gone> {
        let reply = self
            .inner
            .clone()
            .send_message(pb::SendMessageRequest { addressee, text })
            .await
            .map_err(|_| Gone)?;
        Ok(reply.into_inner().number)
    }

    pub async fn kill_object(&self, name: &str) -> Result<bool, Gone> {
        let reply = self
            .inner
            .clone()
            .kill_object(pb::KillObjectRequest { name: name.to_owned() })
            .await
            .map_err(|_| Gone)?;
        Ok(reply.into_inner().killed)
    }
}
