// SPDX-License-Identifier: ISC

use std::fmt;

use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use tokio_stream::StreamExt;

use super::circuit::Circuit;
use super::protocols::{Calls, Events};
use super::{Error, Handle, Held, Patience, ended};
use crate::types::netrom::Alias;
use crate::types::station;
use crate::wire::calls::{Call, Cause, DialEvent, DialRequest, Dialed, Netrom, Outcome, Reject};
use crate::wire::netrom;
use crate::wire::{Found, Local, Settings};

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

struct Placed<P: Calls> {
    held: Held,
    patience: Patience,
    request: DialRequest<P>,
    events: Option<Events<DialEvent<P>>>,
    dialed: Option<Dialed<P>>,
}

pub struct Dialing<P: Calls> {
    placed: Option<Placed<P>>,
}

impl Handle {
    pub async fn call<P: Calls>(&self, dial: P::Dial) -> Result<Circuit<P>, NotConnected<P>> {
        self.dial::<P>(dial).await?.connected().await
    }

    pub async fn call_node_or_alias(
        &self,
        name: station::Id,
        user: station::Id,
    ) -> Result<Circuit<Netrom>, NotConnected<Netrom>> {
        let called = |destination| {
            let options = Settings::default();
            self.call::<Netrom>(netrom::Dial { destination, user, through: None, options })
        };
        match (called(netrom::Called::Node(name)).await, Alias::parse(&name.to_string())) {
            (Err(NotConnected::Failed(Cause::Local(Local::NoRoute))), Ok(alias)) => {
                called(netrom::Called::Alias(alias)).await
            }
            (placed, _) => placed,
        }
    }

    pub async fn dial<P: Calls>(&self, dial: P::Dial) -> Result<Dialing<P>, Error> {
        let request = DialRequest { request_id: self.request_id(), dial };
        let held = self.held();
        let placed = Placed {
            patience: held.patience(),
            held,
            request: request.clone(),
            events: None,
            dialed: None,
        };
        let mut dialing = Dialing { placed: Some(placed) };
        match self.ask(|line| P::dial(line, request.clone())).await {
            Ok((held, events)) => {
                if let Some(placed) = &mut dialing.placed {
                    (placed.held, placed.events) = (held, Some(events));
                }
                Ok(dialing)
            }
            Err(why) => {
                dialing.placed = None;
                Err(why)
            }
        }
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
        loop {
            match self.event().await {
                Ok(DialEvent::Dialing { dialed, number }) => {
                    if self.dialed.replace(dialed).is_none() {
                        return Step::Dialing { number };
                    }
                }
                Ok(DialEvent::Progress(progress)) => return Step::Progress(progress),
                Ok(DialEvent::Outcome(Outcome::Connected(connected))) => {
                    return Step::Connected(Circuit::attach(self.held.clone(), connected));
                }
                Ok(DialEvent::Outcome(Outcome::Failed(cause))) => {
                    return Step::Failed(NotConnected::Failed(cause));
                }
                Err(why) => return Step::Failed(why.into()),
            }
        }
    }

    async fn event(&mut self) -> Result<DialEvent<P>, Error> {
        loop {
            let Some(events) = &mut self.events else {
                let request = &self.request;
                let dial = |line| P::dial(line, request.clone());
                self.events = Some(self.held.persist(&mut self.patience, dial).await?);
                continue;
            };
            let status = match events.next().await {
                Some(Ok(event)) => return Ok(event),
                Some(Err(Error::Refused(status))) => status,
                Some(Err(why)) => return Err(why),
                None => ended(),
            };
            self.events = None;
            self.held.overcome(status, &mut self.patience).await?;
        }
    }

    async fn abandon(mut self, clear: Option<P::Clear>) {
        while self.dialed.is_none() {
            if matches!(self.step().await, Step::Connected(_) | Step::Failed(_)) {
                return;
            }
        }
        let Some(dialed) = self.dialed.clone() else { return };
        let found = self.held.reject(Reject::<P> { call: Call::Dialed(dialed), clear }).await;
        if matches!(found, Ok(Found::Connected)) {
            while !matches!(self.step().await, Step::Connected(_) | Step::Failed(_)) {}
        }
    }
}

impl Held {
    pub(super) async fn reject<P: Calls>(&self, reject: Reject<P>) -> Result<Found, Error> {
        let reply = self
            .persist(&mut self.patience(), |line| {
                let protocol = Some(P::reject(reject.clone()));
                async move { PacketClient::new(line).reject(v1::RejectRequest { protocol }).await }
            })
            .await?;
        Ok(reply.found.into())
    }
}
