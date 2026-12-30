// SPDX-License-Identifier: ISC

use std::fmt;

use packet_api::v1;
use packet_api::v1::ErrorReason;
use packet_api::v1::packet_client::PacketClient;
use tokio::sync::oneshot;
use tokio_stream::StreamExt;

use super::circuit::Circuit;
use super::protocols::{Calls, Events};
use super::{Error, Gone, Handle, Held, ended, gone, over};
use crate::netrom::Alias;
use crate::packet::calls::{
    Bind, Call, Cause, ConnectEvent, ConnectRequest, Dialed, Endpoint, Netrom, Outcome, Reject,
    Rose,
};
use crate::packet::status;
use crate::packet::wire::{Found, Kind, Local, Settings};
use crate::station;
use crate::{netrom, rose};

#[derive(Debug, Clone)]
pub enum NotConnected<P: Calls> {
    Failed(Cause<P::NotConnected>),
    Error(Error),
}

impl<P: Calls> From<Error> for NotConnected<P> {
    fn from(why: Error) -> Self {
        Self::Error(why)
    }
}

impl<P: Calls<NotConnected: fmt::Display>> fmt::Display for NotConnected<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(cause) => cause.fmt(f),
            Self::Error(why) => why.fmt(f),
        }
    }
}

impl<P: Calls<NotConnected: fmt::Display>> std::error::Error for NotConnected<P> {}

pub enum Step<P: Calls> {
    Dialing { number: u64 },
    Progress(P::Progress),
    Connected(Circuit<P>),
    Failed(NotConnected<P>),
}

struct Source<P: Calls> {
    held: Held,
    endpoint: Endpoint<P>,
    owned: bool,
}

impl<P: Calls> Drop for Source<P> {
    fn drop(&mut self) {
        if !self.owned {
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let (held, endpoint) = (self.held.clone(), self.endpoint.clone());
            runtime.spawn(async move { held.close::<P>(endpoint).await });
        }
    }
}

struct Placed<P: Calls> {
    events: Events<ConnectEvent<P>>,
    dialed: Option<Dialed<P>>,
    source: Source<P>,
    kind: Kind,
}

pub struct Dialing<P: Calls> {
    placed: Option<Placed<P>>,
}

impl Handle {
    pub async fn call<P: Calls>(
        &self,
        from: P::Name,
        dial: P::Dial,
    ) -> Result<Circuit<P>, NotConnected<P>> {
        self.dial::<P>(from, dial).await?.connected().await
    }

    pub async fn call_node_or_alias(
        &self,
        name: station::Id,
        user: station::Id,
        options: Settings<netrom::wire::Setting>,
    ) -> Result<Circuit<Netrom>, NotConnected<Netrom>> {
        let called = |destination| {
            let options = options.clone();
            let dial = netrom::wire::Dial { destination, user, through: None, options };
            self.call::<Netrom>(netrom::wire::Name::CallsOnly, dial)
        };
        match (called(netrom::wire::Called::Node(name)).await, Alias::parse(&name.to_string())) {
            (Err(NotConnected::Failed(Cause::Local(Local::NoRoute))), Ok(alias)) => {
                called(netrom::wire::Called::Alias(alias)).await
            }
            (placed, _) => placed,
        }
    }

    pub async fn rose_station(&self, ax25: station::Id) -> Result<rose::wire::Station, Error> {
        let node = self.configuration().await?.identity.rose.ok_or_else(|| {
            let why = "the station's identity names no ROSE node";
            status::refused(ErrorReason::NotConfigured, why)
        })?;
        Ok(rose::wire::Station { address: node.address, ax25 })
    }

    pub async fn call_rose(
        &self,
        user: station::Id,
        dial: rose::wire::Dial,
    ) -> Result<Circuit<Rose>, NotConnected<Rose>> {
        let from = rose::wire::Name::CallsOnly(self.rose_station(user).await?);
        self.call::<Rose>(from, dial).await
    }

    pub async fn dial<P: Calls>(&self, from: P::Name, dial: P::Dial) -> Result<Dialing<P>, Error> {
        let (placed, placing) = oneshot::channel();
        let handle = self.clone();
        tokio::spawn(async move { placed.send(handle.place(from, dial).await) });
        placing.await.unwrap_or_else(|_| Err(Gone::Ended.into()))
    }

    async fn place<P: Calls>(self, from: P::Name, dial: P::Dial) -> Result<Dialing<P>, Error> {
        let asked = Bind { name: from, backlog: None, answer_time: None };
        let (held, endpoint) = self.bound::<P>(&asked).await?;
        Source { held, endpoint, owned: true }.dial(dial).await
    }
}

impl<P: Calls> super::Endpoint<P> {
    pub fn dial(&self, dial: P::Dial) -> impl Future<Output = Result<Dialing<P>, Error>> + use<P> {
        let (held, endpoint) = self.current();
        Source { held, endpoint, owned: false }.dial(dial)
    }
}

impl<P: Calls> Source<P> {
    async fn dial(self, dial: P::Dial) -> Result<Dialing<P>, Error> {
        let kind = Kind::of(P::options(&dial));
        let request = ConnectRequest { endpoint: self.endpoint.clone(), dial };
        let events = self.held.ask(|line| P::connect(line, request)).await?;
        Ok(Dialing { placed: Some(Placed { events, dialed: None, source: self, kind }) })
    }
}

impl<P: Calls> Dialing<P> {
    pub async fn next(&mut self) -> Option<Step<P>> {
        let step = self.placed.as_mut()?.step().await;
        if matches!(step, Step::Connected(_) | Step::Failed(_)) {
            self.placed = None;
        }
        Some(step)
    }

    pub async fn connected(mut self) -> Result<Circuit<P>, NotConnected<P>> {
        loop {
            match self.next().await {
                Some(Step::Connected(circuit)) => return Ok(circuit),
                Some(Step::Failed(why)) => return Err(why),
                Some(Step::Dialing { .. } | Step::Progress(_)) => {}
                None => return Err(Error::from(ended()).into()),
            }
        }
    }

    pub async fn abandon(mut self, clear: Option<P::Clear>) {
        if let Some(placed) = self.placed.take() {
            placed.abandon(clear).await;
        }
    }
}

impl<P: Calls> Drop for Dialing<P> {
    fn drop(&mut self) {
        if let (Some(placed), Ok(runtime)) =
            (self.placed.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(placed.abandon(None));
        }
    }
}

impl<P: Calls> Placed<P> {
    async fn step(&mut self) -> Step<P> {
        match self.event().await {
            Ok(ConnectEvent::Dialing { dialed, number }) => {
                self.dialed = Some(dialed);
                Step::Dialing { number }
            }
            Ok(ConnectEvent::Progress(progress)) => Step::Progress(progress),
            Ok(ConnectEvent::Outcome(Outcome::Connected(connected))) => {
                Step::Connected(Circuit::attach(self.source.held.clone(), connected, self.kind))
            }
            Ok(ConnectEvent::Outcome(Outcome::Failed(cause))) => {
                Step::Failed(NotConnected::Failed(cause))
            }
            Err(why) => Step::Failed(why.into()),
        }
    }

    async fn event(&mut self) -> Result<ConnectEvent<P>, Error> {
        match self.events.next().await {
            Some(event) => event.map_err(over),
            None => Err(gone(ended())),
        }
    }

    async fn abandon(mut self, clear: Option<P::Clear>) {
        while self.dialed.is_none() {
            if matches!(self.step().await, Step::Connected(_) | Step::Failed(_)) {
                return;
            }
        }
        let Some(dialed) = self.dialed.clone() else { return };
        let reject = Reject::<P> { call: Call::Dialed(dialed), clear };
        if self.source.held.reject(reject).await.is_ok() {
            while !matches!(self.step().await, Step::Connected(_) | Step::Failed(_)) {}
        }
    }
}

impl Held {
    pub(super) async fn reject<P: Calls>(&self, reject: Reject<P>) -> Result<Found, Error> {
        let protocol = Some(P::reject(reject));
        let request = v1::RejectRequest { protocol };
        let reply =
            self.ask(|line| async move { PacketClient::new(line).reject(request).await }).await?;
        Ok(reply.found.into())
    }
}
