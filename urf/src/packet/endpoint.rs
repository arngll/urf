// SPDX-License-Identifier: ISC

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::StreamExt;

use super::circuit::Circuit;
use super::dialing::NotConnected;
use super::protocols::{Binds, Calls, Events};
use super::{Error, Gone, Handle, Held, Patience, ended, retrying};
use crate::wire::calls::{
    Answer, Call, Cause, ListenEvent, Outcome, Protocol, Reject, Ring, Ringing,
};
use crate::wire::link::Port;
use crate::wire::{Found, Malformed, Settings, arngll};

const ARRIVALS: usize = 16;

type Arrived<E> = (Held, E);
type InHand = Arc<Mutex<HashSet<Bytes>>>;

pub struct Endpoint<B: Binds> {
    arrivals: mpsc::Receiver<Arrived<B::Event>>,
    in_hand: InHand,
}

#[derive(Debug)]
pub enum Arrival<P: Calls> {
    Ring(Rung<P>),
    Packet(P::Packet),
    Dropped(u64),
    PortChanged(Port),
    Unanswered(Ringing<P>),
    Abandoned(Ringing<P>, Cause<P::Ended>),
    Refused(P::Caller),
}

impl Handle {
    pub async fn bind<B: Binds>(&self, asked: B::Bind) -> Result<Endpoint<B>, Error> {
        let (arrive, arrivals) = mpsc::channel(ARRIVALS);
        let (bound, binding) = oneshot::channel();
        let opening = Listening::<B>::open(self.clone(), asked, arrive);
        tokio::spawn(async move {
            match opening.await {
                Ok((listening, events)) => {
                    let _ = bound.send(Ok(()));
                    listening.run(events).await;
                }
                Err(why) => drop(bound.send(Err(why))),
            }
        });
        binding.await.unwrap_or_else(|_| Err(Gone::Forgotten.into()))?;
        Ok(Endpoint { arrivals, in_hand: InHand::default() })
    }

    async fn bound<B: Binds>(&self, asked: &B::Bind) -> Result<(Held, B::Descriptor), Error> {
        let (held, bound) = self
            .ask(|line| {
                let protocol = Some(B::bind(asked.clone()));
                async move { PacketClient::new(line).bind(v1::BindRequest { protocol }).await }
            })
            .await?;
        let bound = bound.protocol.ok_or_else(|| Malformed::absent("bound.protocol"))?;
        Ok((held, B::descriptor(B::bound(bound)?)))
    }
}

struct Listening<B: Binds> {
    held: Held,
    patience: Patience,
    asked: B::Bind,
    endpoint: B::Descriptor,
    arrive: mpsc::Sender<Arrived<B::Event>>,
}

impl<B: Binds> Listening<B> {
    async fn open(
        handle: Handle,
        asked: B::Bind,
        arrive: mpsc::Sender<Arrived<B::Event>>,
    ) -> Result<(Self, Events<B::Event>), Error> {
        let (held, endpoint) = handle.bound::<B>(&asked).await?;
        let mut opened = Self { patience: held.patience(), held, asked, endpoint, arrive };
        match opened.events().await {
            Ok(events) => Ok((opened, events)),
            Err(why) => {
                opened.close().await;
                Err(why)
            }
        }
    }

    async fn run(mut self, events: Events<B::Event>) {
        let arrive = self.arrive.clone();
        tokio::select! {
            () = self.listen(events) => {}
            () = arrive.closed() => {}
        }
        self.close().await;
    }

    async fn events(&mut self) -> Result<Events<B::Event>, Error> {
        let listening = |line| B::listen(line, self.endpoint.clone());
        self.held.persist(&mut self.patience, listening).await
    }

    async fn listen(&mut self, events: Events<B::Event>) {
        let mut opened = Ok(events);
        loop {
            let why = match opened {
                Ok(events) => self.pass_on(events).await,
                Err(why) => why,
            };
            if let Err(why) = self.recover(why).await {
                ::log::debug!("an endpoint is gone: {why}");
                self.bind().await;
            }
            opened = self.events().await;
        }
    }

    async fn pass_on(&mut self, mut events: Events<B::Event>) -> Error {
        loop {
            match events.next().await {
                Some(Ok(event)) => {
                    let _ = self.arrive.send((self.held.clone(), event)).await;
                }
                Some(Err(Error::Malformed(why))) => ::log::warn!("an arrival is malformed: {why}"),
                Some(Err(why)) => return why,
                None => return ended().into(),
            }
        }
    }

    async fn recover(&mut self, why: Error) -> Result<(), Error> {
        match why {
            Error::Refused(status) => self.held.overcome(status, &mut self.patience).await,
            why => Err(why),
        }
    }

    async fn bind(&mut self) {
        let handle = self.held.handle.clone();
        let bound = retrying().until_ok("binding again", || handle.bound::<B>(&self.asked)).await;
        (self.held, self.endpoint) = bound;
    }

    async fn close(&self) {
        let mut patience = self.held.patience();
        let closing = self.held.persist(&mut patience, |line| {
            let endpoint = Some(B::close(self.endpoint.clone()));
            async move { PacketClient::new(line).close(v1::CloseRequest { endpoint }).await }
        });
        if let Err(why) = closing.await {
            ::log::debug!("closing an endpoint: {why}");
        }
    }
}

impl Endpoint<arngll::Arngll> {
    pub async fn next(&mut self) -> Option<arngll::ListenEvent> {
        self.arrivals.recv().await.map(|(_, event)| event)
    }
}

impl<P: Calls> Endpoint<P> {
    pub async fn next(&mut self) -> Option<Arrival<P>> {
        loop {
            let (held, event) = self.arrivals.recv().await?;
            let arrival = match event {
                ListenEvent::Ring(ring) => {
                    let Some(rung) = Rung::new(held, ring, &self.in_hand) else { continue };
                    Arrival::Ring(rung)
                }
                ListenEvent::Received(packet) => Arrival::Packet(packet),
                ListenEvent::Dropped(count) => Arrival::Dropped(count),
                ListenEvent::PortChanged(port) => Arrival::PortChanged(port),
                ListenEvent::Unanswered(ringing) => Arrival::Unanswered(ringing),
                ListenEvent::Abandoned(ringing, cause) => Arrival::Abandoned(ringing, cause),
                ListenEvent::Refused(caller) => Arrival::Refused(caller),
            };
            return Some(arrival);
        }
    }
}

fn lock(in_hand: &InHand) -> MutexGuard<'_, HashSet<Bytes>> {
    in_hand.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Rung<P: Calls> {
    call: Option<Ringer<P>>,
    ring: Ring<P>,
}

struct Ringer<P: Calls> {
    held: Held,
    ringing: Ringing<P>,
    in_hand: InHand,
}

impl<P: Calls> std::fmt::Debug for Rung<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.ring.fmt(f)
    }
}

impl<P: Calls> Rung<P> {
    fn new(held: Held, ring: Ring<P>, in_hand: &InHand) -> Option<Self> {
        let ringing = ring.ringing.clone();
        if !lock(in_hand).insert(ringing.clone().into_bytes()) {
            return None;
        }
        let call = Some(Ringer { held, ringing, in_hand: in_hand.clone() });
        Some(Self { call, ring })
    }

    pub fn number(&self) -> u64 {
        self.ring.number
    }

    pub fn caller(&self) -> &P::Caller {
        &self.ring.caller
    }

    pub fn ringing(&self) -> &Ringing<P> {
        &self.ring.ringing
    }

    pub async fn answer(
        &mut self,
        options: Settings<<P as Protocol>::Setting>,
    ) -> Result<Circuit<P>, NotConnected<P>> {
        let Some(call) = &self.call else {
            return Err(Error::from(Gone::Forgotten).into());
        };
        let outcome = call.answer(options).await;
        if !matches!(outcome, Err(Error::Refused(_))) {
            self.call = None;
        }
        outcome?
    }

    pub async fn reject(mut self, clear: Option<P::Clear>) {
        if let Some(call) = self.call.take() {
            call.reject(clear).await;
        }
    }
}

impl<P: Calls> Drop for Rung<P> {
    fn drop(&mut self) {
        if let (Some(call), Ok(runtime)) = (self.call.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(call.reject(None));
        }
    }
}

impl<P: Calls> Ringer<P> {
    async fn answer(
        &self,
        options: Settings<<P as Protocol>::Setting>,
    ) -> Result<Result<Circuit<P>, NotConnected<P>>, Error> {
        let answer = Answer::<P> { ringing: self.ringing.clone(), options };
        let reply = self
            .held
            .persist(&mut self.held.patience(), |line| {
                let protocol = Some(P::answer(answer.clone()));
                async move { PacketClient::new(line).answer(v1::AnswerRequest { protocol }).await }
            })
            .await?;
        let answered = reply.protocol.ok_or_else(|| Malformed::absent("answered.protocol"))?;
        Ok(match P::answered(answered)? {
            Outcome::Connected(connected) => Ok(Circuit::attach(self.held.clone(), connected)),
            Outcome::Failed(cause) => Err(NotConnected::Failed(cause)),
        })
    }

    async fn reject(self, clear: Option<P::Clear>) {
        let reject = Reject::<P> { call: Call::Ringing(self.ringing.clone()), clear };
        if matches!(self.held.reject(reject).await, Ok(Found::Connected)) {
            drop(self.answer(Settings::default()).await);
        }
    }
}

impl<P: Calls> Drop for Ringer<P> {
    fn drop(&mut self) {
        lock(&self.in_hand).remove(self.ringing.as_ref());
    }
}
