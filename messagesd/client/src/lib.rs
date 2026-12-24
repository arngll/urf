// SPDX-License-Identifier: ISC

pub mod abtp;
pub mod bbs;
pub mod delivery;
pub mod forward;
pub mod hadr;
pub mod message;
#[cfg(any(test, feature = "test-util"))]
pub mod test_util;
pub mod wire;

use std::os::unix::net::UnixStream;
use std::time::Duration;

use messages_api::v1;
use messages_api::v1::GetNextIdRequest;
use messages_api::v1::control_client::ControlClient;
use messages_api::v1::messages_client::MessagesClient;
use urf::calls::Calls;
use urf::config::ForwardRemoteConfig;
use urf::dial::Address;
use urf::store::StoreError;

pub const LARGEST: usize = 64 * 1024 * 1024;

const WITHIN: Duration = Duration::from_secs(30);

const THREAD: &str = "messagesd-calls";

#[derive(Clone)]
pub struct Client {
    pub messages: message::Handle,
    pub hadr: hadr::Handle,
    calls: Calls,
}

impl Client {
    pub fn at(address: &Address) -> Result<Self, StoreError> {
        Self::at_within(address, WITHIN)
    }

    pub fn at_within(address: &Address, within: Duration) -> Result<Self, StoreError> {
        Ok(Self::calling(Calls::start(THREAD, within, || Ok(urf::dial::dial_lazy(address)))?))
    }

    pub fn over(stream: UnixStream) -> Result<Self, StoreError> {
        let calls = Calls::start(THREAD, WITHIN, || {
            stream.set_nonblocking(true)?;
            Ok(urf::dial::over(tokio::net::UnixStream::from_std(stream)?))
        })?;
        Ok(Self::calling(calls))
    }

    fn calling(calls: Calls) -> Self {
        Self {
            messages: message::Handle::new(calls.clone()),
            hadr: hadr::Handle::new(calls.clone()),
            calls,
        }
    }

    pub async fn answers(&self) -> Result<(), StoreError> {
        let mut messages = MessagesClient::new(self.calls.channel());
        let next_id = async move { messages.get_next_id(GetNextIdRequest {}).await };
        self.calls.ask(next_id).await.map(drop).map_err(|error| wire::failed(&error))
    }

    pub fn forward(&self, partners: &[ForwardRemoteConfig]) -> forward::Handle {
        forward::spawn(&self.calls, partners)
    }

    pub async fn quiesce(&self) -> Result<(), StoreError> {
        let mut client = ControlClient::new(self.calls.channel());
        let asked = self.calls.ask(async move { client.quiesce(v1::QuiesceRequest {}).await });
        asked.await.map(drop).map_err(|error| wire::failed(&error))
    }
}
