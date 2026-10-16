// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use station_api::v1;
use tonic::transport::Channel;

use super::{Error, Protocol};
use crate::types::station;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub number: u64,
    pub caller: station::Id,
    pub protocol: Protocol,
    pub service: String,
    pub pid: u32,
    pub since: Timestamp,
}

impl TryFrom<v1::Session> for Session {
    type Error = Error;

    fn try_from(session: v1::Session) -> Result<Self, Error> {
        let since = session.since.ok_or(Error::Malformed("session start"))?;
        let since = Timestamp::new(since.seconds, since.nanos)
            .map_err(|_| Error::Malformed("session start"))?;
        Ok(Self {
            number: session.number,
            caller: station::Id::parse(&session.caller)
                .map_err(|_| Error::Malformed("session caller"))?,
            protocol: session.protocol().try_into()?,
            service: session.service,
            pid: session.pid,
            since,
        })
    }
}

impl From<&Session> for v1::Session {
    fn from(session: &Session) -> Self {
        Self {
            number: session.number,
            caller: session.caller.to_string(),
            protocol: v1::Protocol::from(session.protocol).into(),
            service: session.service.clone(),
            pid: session.pid,
            since: Some(prost_types::Timestamp {
                seconds: session.since.as_second(),
                nanos: session.since.subsec_nanosecond(),
            }),
        }
    }
}

#[derive(Clone)]
pub struct Sessions {
    client: v1::sessions_client::SessionsClient<Channel>,
}

impl Sessions {
    pub(super) fn new(channel: Channel) -> Self {
        Self { client: v1::sessions_client::SessionsClient::new(channel) }
    }

    pub async fn list(&mut self) -> Result<Vec<Session>, Error> {
        let reply = self.client.list(v1::ListRequest {}).await?.into_inner();
        reply.sessions.into_iter().map(Session::try_from).collect()
    }
}
