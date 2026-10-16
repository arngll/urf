// SPDX-License-Identifier: ISC

mod bind;
mod circuit;
mod ends;
#[cfg(feature = "kdl")]
pub mod identity;
mod listener;
mod monitor;
#[cfg(feature = "full")]
mod protocol;
mod wire;

use std::sync::Arc;

use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use packet_api::v1::station_client::StationClient;
use tokio::sync::{Mutex, watch};
use tonic::transport::Channel;
use tonic_types::StatusExt;

pub use bind::{Bind, Received, Sender, Ui};
pub use circuit::{Circuit, Event, Writer};
pub use ends::{
    Caller, Closed, Connect, ConnectFailed, Ends, Established, Listen, Local, NotEstablished,
    failed,
};
#[cfg(feature = "kdl")]
pub use identity::Identity;
pub use listener::{Held, Listener};
pub use monitor::{Monitor, Observed};
#[cfg(feature = "full")]
pub use protocol::{Attachment, Listeners, Protocol, ProtocolError, dial};
#[cfg(all(feature = "full", any(test, feature = "test-util")))]
pub use protocol::{Dial, Scripted, SentUi};
pub use wire::{ClientPid, Malformed};

use crate::types::{port, station};

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("{}", .0.message())]
    Status(tonic::Status),
    #[error(transparent)]
    Malformed(#[from] Malformed),
}

impl From<tonic::Status> for Error {
    fn from(status: tonic::Status) -> Self {
        Self::Status(status)
    }
}

impl Error {
    pub fn reason(&self) -> Option<v1::ErrorReason> {
        match self {
            Self::Status(status) => reason_of(status),
            Self::Malformed(_) => Some(v1::ErrorReason::Malformed),
        }
    }
}

fn reason_of(status: &tonic::Status) -> Option<v1::ErrorReason> {
    let info = status.get_error_details().error_info().cloned()?;
    (info.domain == "packet.v1")
        .then(|| v1::ErrorReason::from_str_name(&format!("ERROR_REASON_{}", info.reason)))
        .flatten()
}

fn is(status: &tonic::Status, reason: v1::ErrorReason) -> bool {
    reason_of(status) == Some(reason)
}

struct Registration {
    client: v1::Client,
    instance: Vec<u8>,
}

struct Inner {
    channel: Channel,
    registration: Mutex<Registration>,
    generation: watch::Sender<u64>,
}

#[derive(Clone)]
pub struct Handle {
    inner: Arc<Inner>,
}

impl Handle {
    pub async fn register(channel: Channel) -> Result<Self, Error> {
        let reply = PacketClient::new(channel.clone())
            .register(v1::RegisterRequest { resume: None })
            .await?
            .into_inner();
        let registration =
            Registration { client: reply.client.unwrap_or_default(), instance: reply.instance };
        Ok(Self {
            inner: Arc::new(Inner {
                channel,
                registration: Mutex::new(registration),
                generation: watch::channel(0).0,
            }),
        })
    }

    fn packet(&self) -> PacketClient<Channel> {
        PacketClient::new(self.inner.channel.clone())
    }

    fn station(&self) -> StationClient<Channel> {
        StationClient::new(self.inner.channel.clone())
    }

    pub fn instance(&self) -> watch::Receiver<u64> {
        self.inner.generation.subscribe()
    }

    fn generation(&self) -> u64 {
        *self.inner.generation.borrow()
    }

    async fn reregister(&self) -> Result<(), Error> {
        let mut registration = self.inner.registration.lock().await;
        let resumed = self
            .packet()
            .register(v1::RegisterRequest { resume: Some(registration.client.clone()) })
            .await;
        let reply = match resumed {
            Ok(reply) => reply.into_inner(),
            Err(status)
                if is(&status, v1::ErrorReason::StaleInstance)
                    || is(&status, v1::ErrorReason::UnknownDescriptor) =>
            {
                let reply = self.packet().register(v1::RegisterRequest { resume: None }).await?;
                self.inner.generation.send_modify(|generation| *generation += 1);
                log::warn!("packetd restarted or forgot this client; registered anew");
                reply.into_inner()
            }
            Err(status) => return Err(status.into()),
        };
        registration.client = reply.client.unwrap_or_default();
        registration.instance = reply.instance;
        Ok(())
    }

    async fn retrying<T, F, Fut>(&self, mut call: F) -> Result<T, Error>
    where
        F: FnMut(PacketClient<Channel>) -> Fut,
        Fut: std::future::Future<Output = Result<T, tonic::Status>>,
    {
        match call(self.packet()).await {
            Err(status) if is(&status, v1::ErrorReason::NotRegistered) => {
                self.reregister().await?;
                Ok(call(self.packet()).await?)
            }
            result => Ok(result?),
        }
    }

    pub async fn unregister(&self) -> Result<(), Error> {
        let client = self.inner.registration.lock().await.client.clone();
        self.packet().unregister(v1::UnregisterRequest { client: Some(client) }).await?;
        Ok(())
    }

    pub async fn connect(&self, to: Connect) -> Result<Circuit, Error> {
        let request = v1::ConnectRequest::from(&to);
        let reply = self
            .retrying(|mut client| {
                let request = request.clone();
                async move { client.connect(request).await.map(tonic::Response::into_inner) }
            })
            .await?;
        Circuit::attach(self.clone(), reply.circuit.unwrap_or_default(), reply.number, None).await
    }

    pub async fn listen(&self, on: Listen) -> Result<Listener, Error> {
        Listener::open(self.clone(), on).await
    }

    pub async fn bind(
        &self,
        port: port::Name,
        address: station::Id,
        pids: Vec<u8>,
    ) -> Result<Bind, Error> {
        Bind::open(self.clone(), port, address, pids).await
    }

    pub async fn monitor(&self, ports: Vec<port::Name>) -> Result<Monitor, Error> {
        Monitor::open(self.clone(), ports).await
    }

    pub async fn ports(&self) -> Result<Vec<port::Name>, Error> {
        let reply = self.station().ports(v1::PortsRequest {}).await?.into_inner();
        Ok(reply
            .ports
            .iter()
            .filter_map(|p| port::Name::parse(&p.name).map_err(|e| log::warn!("{e}")).ok())
            .collect())
    }

    pub async fn configure(
        &self,
        identity: v1::ConfigureRequest,
    ) -> Result<v1::ConfigureReply, Error> {
        Ok(self.station().configure(identity).await?.into_inner())
    }

    pub async fn configuration(&self) -> Result<v1::ConfigureReply, Error> {
        Ok(self.station().configuration(v1::ConfigurationRequest {}).await?.into_inner())
    }

    pub async fn route_add(&self, route: v1::RouteAddRequest) -> Result<(), Error> {
        self.station().route_add(route).await?;
        Ok(())
    }

    pub async fn route_remove(&self, route: v1::RouteRemoveRequest) -> Result<(), Error> {
        self.station().route_remove(route).await?;
        Ok(())
    }

    pub async fn route_stat(&self) -> Result<v1::RouteStatReply, Error> {
        Ok(self.station().route_stat(v1::RouteStatRequest {}).await?.into_inner())
    }

    pub async fn objects(&self) -> Result<v1::ObjectsReply, Error> {
        Ok(self.station().objects(v1::ObjectsRequest {}).await?.into_inner())
    }

    async fn disconnect(&self, circuit: v1::Circuit) {
        let _ = self
            .retrying(|mut client| {
                let circuit = circuit.clone();
                async move { client.disconnect(v1::DisconnectRequest { circuit: Some(circuit) }).await }
            })
            .await;
    }

    async fn close(&self, object: v1::close_request::Object) {
        let _ = self
            .retrying(|mut client| {
                let object = object.clone();
                async move { client.close(v1::CloseRequest { object: Some(object) }).await }
            })
            .await;
    }
}

#[cfg(test)]
mod tests;

#[cfg(any(test, feature = "test-util"))]
pub mod double;

#[cfg(test)]
mod handle_tests;
