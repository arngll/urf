// SPDX-License-Identifier: ISC

use jiff::Timestamp;
use station_api::v1;
use tonic::transport::Channel;

use super::Error;
use crate::transport::Address;
use crate::transport::Protocol;
use crate::types::{port, station};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub protocol: Protocol,
    pub called: Address,
    pub port: Option<port::Name>,
}

impl std::fmt::Display for Placed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({}", self.called, self.protocol)?;
        if let Some(port) = &self.port {
            write!(f, " port {port}")?;
        }
        f.write_str(")")
    }
}

impl TryFrom<v1::Placed> for Placed {
    type Error = Error;

    fn try_from(placed: v1::Placed) -> Result<Self, Error> {
        Ok(Self {
            protocol: placed.protocol().try_into()?,
            called: placed.called.parse().map_err(|_| Error::Malformed("placed call"))?,
            port: port_named(&placed.port, "placed call's port")?,
        })
    }
}

impl From<&Placed> for v1::Placed {
    fn from(placed: &Placed) -> Self {
        Self {
            protocol: v1::Protocol::from(placed.protocol).into(),
            called: placed.called.to_string(),
            port: placed.port.as_ref().map(ToString::to_string).unwrap_or_default(),
        }
    }
}

fn port_named(text: &str, what: &'static str) -> Result<Option<port::Name>, Error> {
    if text.is_empty() {
        return Ok(None);
    }
    port::Name::parse(text).map(Some).map_err(|_| Error::Malformed(what))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub number: u64,
    pub caller: station::Id,
    pub protocol: Protocol,
    pub service: String,
    pub pid: u32,
    pub since: Timestamp,
    pub remote: Option<Address>,
    pub port: Option<port::Name>,
    pub doing: Option<String>,
    pub placed: Option<Placed>,
}

impl Session {
    pub fn arrival(&self) -> String {
        let port = self.port.as_ref().map(|port| format!(" port {port}")).unwrap_or_default();
        let remote = match &self.remote {
            Some(Address::Station(id)) if *id == self.caller => String::new(),
            Some(remote) => format!(" {remote}"),
            None => String::new(),
        };
        format!("{} ({}{port}{remote})", self.caller, self.protocol)
    }
}

impl TryFrom<v1::Session> for Session {
    type Error = Error;

    fn try_from(session: v1::Session) -> Result<Self, Error> {
        let since = session.since.ok_or(Error::Malformed("session start"))?;
        let since = Timestamp::new(since.seconds, since.nanos)
            .map_err(|_| Error::Malformed("session start"))?;
        let remote = (!session.remote.is_empty())
            .then(|| session.remote.parse().map_err(|_| Error::Malformed("session remote")))
            .transpose()?;
        Ok(Self {
            number: session.number,
            caller: station::Id::parse(&session.caller)
                .map_err(|_| Error::Malformed("session caller"))?,
            protocol: session.protocol().try_into()?,
            service: session.service,
            pid: session.pid,
            since,
            remote,
            port: port_named(&session.port, "session port")?,
            doing: (!session.doing.is_empty()).then_some(session.doing),
            placed: session.placed.map(Placed::try_from).transpose()?,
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
            remote: session.remote.as_ref().map(ToString::to_string).unwrap_or_default(),
            port: session.port.as_ref().map(ToString::to_string).unwrap_or_default(),
            doing: session.doing.clone().unwrap_or_default(),
            placed: session.placed.as_ref().map(v1::Placed::from),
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

    pub async fn list(&self) -> Result<Vec<Session>, Error> {
        let reply = self.client.clone().list(v1::ListRequest {}).await?.into_inner();
        reply.sessions.into_iter().map(Session::try_from).collect()
    }

    pub async fn doing(&self, doing: &str) -> Result<(), Error> {
        self.client.clone().doing(v1::DoingRequest { doing: doing.to_owned() }).await?;
        Ok(())
    }

    pub async fn tell(&self, number: u64, text: &str) -> Result<(), Error> {
        self.client.clone().tell(v1::TellRequest { number, text: text.to_owned() }).await?;
        Ok(())
    }
}
