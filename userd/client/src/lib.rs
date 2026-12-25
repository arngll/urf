// SPDX-License-Identifier: ISC

pub mod auth;
pub mod profile;
pub mod sessions;
mod unanswered;
pub mod wire;
pub mod wp;

use std::os::unix::net::UnixStream;
use std::time::Duration;

pub use unanswered::{Unanswered, unless_answered};

use urf::calls::Calls;
use urf::dial::Address;
use urf::store::StoreError;
use user_api::v1::CountProfilesRequest;
use user_api::v1::profiles_client::ProfilesClient;

const WITHIN: Duration = Duration::from_secs(30);

const THREAD: &str = "userd-calls";

#[derive(Clone)]
pub struct Client {
    pub auth: auth::AuthService,
    pub profiles: profile::Handle,
    pub wp: wp::Handle,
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
            auth: auth::AuthService::new(calls.clone()),
            wp: wp::Handle::new(calls.clone()),
            profiles: profile::Handle::new(calls.clone()),
            calls,
        }
    }

    pub async fn answers(&self) -> Result<(), StoreError> {
        let mut profiles = ProfilesClient::new(self.calls.channel());
        let count = async move { profiles.count(CountProfilesRequest {}).await };
        self.calls.ask(count).await.map(drop).map_err(|error| wire::failed(&error))
    }
}
