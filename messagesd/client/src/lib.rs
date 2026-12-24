// SPDX-License-Identifier: ISC

pub mod bbs;
pub mod delivery;
pub mod hadr;
pub mod message;
pub mod wire;

mod calls;

use std::os::unix::net::UnixStream;
use std::time::Duration;

use urf::dial::Address;
use urf::store::StoreError;

use calls::Calls;

pub const LARGEST: usize = 64 * 1024 * 1024;

const WITHIN: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Client {
    pub messages: message::Handle,
    pub hadr: hadr::Handle,
}

impl Client {
    pub fn at(address: &Address) -> Result<Self, StoreError> {
        Self::at_within(address, WITHIN)
    }

    pub fn at_within(address: &Address, within: Duration) -> Result<Self, StoreError> {
        Ok(Self::calling(Calls::start(within, || Ok(urf::dial::dial_lazy(address)))?))
    }

    pub fn over(stream: UnixStream) -> Result<Self, StoreError> {
        let calls = Calls::start(WITHIN, || {
            stream.set_nonblocking(true)?;
            Ok(urf::dial::over(tokio::net::UnixStream::from_std(stream)?))
        })?;
        Ok(Self::calling(calls))
    }

    fn calling(calls: Calls) -> Self {
        Self { messages: message::Handle::new(calls.clone()), hadr: hadr::Handle::new(calls) }
    }
}
