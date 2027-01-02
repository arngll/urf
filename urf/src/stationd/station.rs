// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use station_api::v1;
use station_api::v1::station_client::StationClient;
use tonic::transport::Channel;

use super::Error;
use crate::calls::{Calls, Service, WITHIN};
use crate::dial::Address;
use crate::time;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub started: Timestamp,
}

impl From<Stats> for v1::StatsReply {
    fn from(stats: Stats) -> Self {
        let Stats { started } = stats;
        Self { started: Some(time::wire_timestamp(started)) }
    }
}

impl TryFrom<v1::StatsReply> for Stats {
    type Error = Error;

    fn try_from(reply: v1::StatsReply) -> Result<Self, Error> {
        let started = reply.started.ok_or(Error::Malformed("time"))?;
        let started = time::timestamp(&started).map_err(|_| Error::Malformed("time"))?;
        Ok(Self { started })
    }
}

#[derive(Clone)]
pub struct Station {
    service: Service<StationClient<Channel>, Error>,
}

impl Station {
    pub fn at(address: &Address) -> Self {
        let calls = Calls::at(address, WITHIN);
        let client = StationClient::new(calls.channel());
        Self { service: Service::new(calls, client, Error::Call) }
    }

    pub async fn stats(&self) -> Result<Stats, Error> {
        let asked = |mut client: StationClient<Channel>| async move {
            client.stats(v1::StatsRequest {}).await
        };
        self.service.ask(asked).await?.try_into()
    }
}

#[cfg(test)]
mod properties;
