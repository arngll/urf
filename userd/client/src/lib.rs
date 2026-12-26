// SPDX-License-Identifier: ISC

pub mod auth;
mod error;
mod password_login;
pub mod profile;
mod refusal;
pub mod sessions;
pub mod srp;
mod unanswered;
pub mod wire;
pub mod wp;

use std::os::unix::net::UnixStream;
use std::time::Duration;

pub use error::{Error, WriteError};
pub use password_login::{Checked, PasswordLogin};
pub use refusal::delay_refusal;
pub use unanswered::{Unanswered, unless_answered};

use urf::calls::{Calls, WITHIN};
use urf::dial::Address;
use user_api::v1::CountProfilesRequest;
use user_api::v1::profiles_client::ProfilesClient;

#[derive(Clone)]
pub struct Client {
    pub auth: auth::AuthService,
    pub profiles: profile::Handle,
    pub wp: wp::Handle,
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
            auth: auth::AuthService::new(calls.clone()),
            wp: wp::Handle::new(calls.clone()),
            profiles: profile::Handle::new(calls.clone()),
            calls,
        }
    }

    pub async fn answers(&self) -> Result<(), Error> {
        let mut profiles = ProfilesClient::new(self.calls.channel());
        let count = async move { profiles.count(CountProfilesRequest {}).await };
        self.calls.ask(count).await.map(drop).map_err(Error::Call)
    }
}
