// SPDX-License-Identifier: ISC

use std::num::NonZeroU64;
use std::time::Duration;

use bstr::BString;
use jiff::Timestamp;
use tonic::transport::Channel;
use user_api::v1;

use urf::port;
use urf::station;
use urf::transport::{Address, Protocol};

mod wire;

pub const FIRST_WAIT: Duration = Duration::from_millis(100);
pub const LONGEST_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("userd: {}", .0.message())]
    Status(#[from] tonic::Status),
    #[error("a malformed {0}")]
    Malformed(&'static str),
    #[error("the station is shutting down")]
    ShuttingDown,
}

fn not_opened(status: tonic::Status) -> Error {
    match status.code() {
        tonic::Code::FailedPrecondition => Error::ShuttingDown,
        _ => Error::Status(status),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Number(NonZeroU64);

impl Number {
    pub fn new(number: u64) -> Option<Self> {
        NonZeroU64::new(number).map(Self)
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }
}

impl From<NonZeroU64> for Number {
    fn from(number: NonZeroU64) -> Self {
        Self(number)
    }
}

impl std::fmt::Display for Number {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for Number {
    type Err = std::num::ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub number: Number,
    pub caller: station::Id,
    pub protocol: Protocol,
    pub service: String,
    pub pid: Option<u32>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    Absent,
    Holder,
    Program,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lines {
    Shown,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    pub number: Option<Number>,
    pub caller: station::Id,
    pub protocol: Protocol,
    pub service: String,
    pub pid: Option<u32>,
    pub since: Timestamp,
    pub remote: Option<Address>,
    pub port: Option<port::Name>,
    pub terminal: Terminal,
}

#[derive(Clone)]
pub struct Sessions {
    client: v1::sessions_client::SessionsClient<Channel>,
}

impl Sessions {
    pub fn at(address: &urf::dial::Address) -> Self {
        Self::over(urf::dial::dial_lazy_within(address, urf::dial::REPLY))
    }

    pub fn over(channel: Channel) -> Self {
        Self { client: v1::sessions_client::SessionsClient::new(channel) }
    }

    pub async fn open(&self, opening: &Opening) -> Result<Opened, Error> {
        let opened = self.client.clone().open(v1::OpenRequest::from(opening)).await;
        let mut events = opened.map_err(not_opened)?.into_inner();
        let first = events.message().await?.and_then(|first| first.event);
        let Some(v1::session_event::Event::Opened(opened)) = first else {
            return Err(Error::Malformed("answer to a session opened"));
        };
        let number = Number::new(opened.number).ok_or(Error::Malformed("session number"))?;
        Ok(Opened { seat: self.seat(number), told: Told { events } })
    }

    pub fn seat(&self, number: Number) -> Seat {
        Seat { sessions: self.clone(), number }
    }

    pub async fn list(&self) -> Result<Vec<Session>, Error> {
        let reply = self.client.clone().list(v1::ListRequest {}).await?.into_inner();
        reply.sessions.into_iter().map(Session::try_from).collect()
    }

    pub async fn tell(&self, number: Number, text: impl AsRef<[u8]>) -> Result<(), Error> {
        let request = v1::TellRequest { number: number.get(), text: text.as_ref().to_vec() };
        self.client.clone().tell(request).await?;
        Ok(())
    }

    pub async fn tell_all(&self, text: impl AsRef<[u8]>) -> Result<u64, Error> {
        let request = v1::TellAllRequest { text: text.as_ref().to_vec() };
        Ok(self.client.clone().tell_all(request).await?.into_inner().told)
    }

    pub async fn tell_user(
        &self,
        user: &station::Callsign,
        text: impl AsRef<[u8]>,
    ) -> Result<u64, Error> {
        let callsign = user.to_string();
        let request = v1::TellUserRequest { callsign, text: text.as_ref().to_vec() };
        Ok(self.client.clone().tell_user(request).await?.into_inner().told)
    }

    pub async fn drain(&self) -> Result<Draining, Error> {
        let mut events = self.client.clone().drain(v1::DrainRequest {}).await?.into_inner();
        match events.message().await?.and_then(|first| first.event) {
            Some(v1::drain_event::Event::Draining(v1::Draining { sessions })) => {
                Ok(Draining { sessions, events })
            }
            _ => Err(Error::Malformed("answer to a drain")),
        }
    }
}

pub struct Draining {
    pub sessions: u64,
    events: tonic::Streaming<v1::DrainEvent>,
}

impl Draining {
    pub async fn drained(mut self) -> Result<(), Error> {
        match self.events.message().await?.and_then(|last| last.event) {
            Some(v1::drain_event::Event::Drained(v1::Drained {})) => Ok(()),
            _ => Err(Error::Malformed("end of a drain")),
        }
    }
}

pub struct Opened {
    pub seat: Seat,
    pub told: Told,
}

pub struct Told {
    events: tonic::Streaming<v1::SessionEvent>,
}

impl Told {
    pub async fn next(&mut self) -> Result<Option<BString>, Error> {
        match self.events.message().await? {
            None => Ok(None),
            Some(v1::SessionEvent { event: Some(v1::session_event::Event::Told(told)) }) => {
                Ok(Some(told.text.into()))
            }
            Some(_) => Err(Error::Malformed("session event")),
        }
    }

    pub async fn show<F: Future<Output = bool>>(&mut self, mut write: impl FnMut(BString) -> F) {
        loop {
            match self.next().await {
                Ok(Some(text)) => {
                    if !write(text).await {
                        log::debug!("a session was told something after its terminal had gone");
                    }
                }
                Ok(None) => return,
                Err(e) => {
                    log::warn!("{e}");
                    return;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacedCall(u64);

#[derive(Clone)]
pub struct Seat {
    sessions: Sessions,
    number: Number,
}

impl Seat {
    pub fn number(&self) -> Number {
        self.number
    }

    pub async fn hang_up(&self) -> Result<(), Error> {
        self.client().hang_up(v1::HangUpRequest { number: self.number.get() }).await?;
        Ok(())
    }

    pub async fn started(&self, pid: u32) -> Result<(), Error> {
        self.client().started(v1::StartedRequest { number: self.number.get(), pid }).await?;
        Ok(())
    }

    pub async fn doing(&self, doing: &str, lines: Lines) -> Result<(), Error> {
        let request = v1::DoingRequest {
            number: self.number.get(),
            doing: doing.to_owned(),
            refuses_lines: lines == Lines::Refused,
        };
        self.client().doing(request).await?;
        Ok(())
    }

    pub async fn hear(&self) -> Result<Told, Error> {
        let request = v1::HearRequest { number: self.number.get() };
        Ok(Told { events: self.client().hear(request).await?.into_inner() })
    }

    pub async fn call_placed(&self, placed: &Placed) -> Result<PlacedCall, Error> {
        let request =
            v1::CallPlacedRequest { number: self.number.get(), placed: Some(placed.into()) };
        Ok(PlacedCall(self.client().call_placed(request).await?.into_inner().call))
    }

    pub async fn call_ended(&self, PlacedCall(call): PlacedCall) -> Result<(), Error> {
        self.client().call_ended(v1::CallEndedRequest { number: self.number.get(), call }).await?;
        Ok(())
    }

    fn client(&self) -> v1::sessions_client::SessionsClient<Channel> {
        self.sessions.client.clone()
    }
}

#[cfg(test)]
mod tests;
