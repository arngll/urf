// SPDX-License-Identifier: ISC

pub mod auth;
pub mod profile;
pub mod sessions;
pub mod wire;
pub mod wp;

use std::os::unix::net::UnixStream;
use std::time::Duration;

use urf::calls::Calls;
use urf::dial::Address;
use urf::store::StoreError;

const WITHIN: Duration = Duration::from_secs(30);

const THREAD: &str = "userd-calls";

#[derive(Clone)]
pub struct Client {
    pub auth: auth::AuthService,
    pub profiles: profile::Handle,
    pub wp: wp::Handle,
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
            profiles: profile::Handle::new(calls),
        }
    }
}
