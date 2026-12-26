// SPDX-License-Identifier: ISC

pub mod abtp;
pub mod delivery;
mod error;
pub mod forward;
pub mod fwd_history;
pub mod hadr;
pub mod message;
#[cfg(test)]
mod test_util;
pub mod traffic;
pub mod wire;

use std::os::unix::net::UnixStream;
use std::time::Duration;

use messages_api::v1;
use messages_api::v1::GetNextIdRequest;
use messages_api::v1::control_client::ControlClient;
use messages_api::v1::messages_client::MessagesClient;
use urf::calls::{Calls, WITHIN};
use urf::dial::Address;
use urf_config::ForwardRemoteConfig;

pub use error::{Error, Refusal};

pub const LARGEST: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct Client {
    pub messages: message::Handle,
    pub hadr: hadr::Handle,
    pub traffic: traffic::Handle,
    calls: Calls,
}

impl Client {
    pub fn at(address: &Address) -> Self {
        Self::at_within(address, WITHIN)
    }

    pub fn at_within(address: &Address, within: Duration) -> Self {
        Self::calling(Calls::at(address, within))
    }

    pub fn over(stream: UnixStream) -> std::io::Result<Self> {
        Ok(Self::calling(Calls::over(stream, WITHIN)?))
    }

    fn calling(calls: Calls) -> Self {
        Self {
            messages: message::Handle::new(calls.clone()),
            hadr: hadr::Handle::new(calls.clone()),
            traffic: traffic::Handle::new(calls.clone()),
            calls,
        }
    }

    pub async fn answers(&self) -> Result<(), Error> {
        let mut messages = MessagesClient::new(self.calls.channel());
        let next_id = async move { messages.get_next_id(GetNextIdRequest {}).await };
        self.calls.ask(next_id).await.map(drop).map_err(wire::failed)
    }

    pub fn forward(&self, partners: &[ForwardRemoteConfig]) -> forward::Handle {
        forward::Handle::new(self.calls.clone(), partners)
    }

    pub async fn quiesce(&self) -> Result<(), Error> {
        let mut client = ControlClient::new(self.calls.channel());
        let asked = self.calls.ask(async move { client.quiesce(v1::QuiesceRequest {}).await });
        asked.await.map(drop).map_err(wire::failed)
    }
}
