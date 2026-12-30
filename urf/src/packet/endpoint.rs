// SPDX-License-Identifier: ISC

use packet_api::v1;
use packet_api::v1::packet_client::PacketClient;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_stream::StreamExt;

use super::circuit::Circuit;
use super::dialing::NotConnected;
use super::protocols::{Binds, Calls, Events};
use super::{Error, Gone, Handle, Held, ended, gone, over, retrying};
use crate::arngll;
use crate::arngll::Group;
use crate::packet::calls::{
    Answer, Call, Cause, ListenEvent, Outcome, Protocol, Reject, Ring, Ringing,
};
use crate::packet::link::Port;
use crate::packet::wire::{Kind, Malformed, Settings};

const ARRIVALS: usize = 16;

type Arrived<E> = (Held, E);

pub struct Endpoint<B: Binds> {
    arrivals: mpsc::Receiver<Arrived<B::Event>>,
    current: watch::Receiver<(Held, B::Descriptor)>,
    bound: watch::Receiver<bool>,
    asked: watch::Sender<B::Bind>,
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
    Handed(Ringing<P>),
}

impl Handle {
    pub async fn bind<B: Binds>(&self, asked: B::Bind) -> Result<Endpoint<B>, Error> {
        let (arrive, arrivals) = mpsc::channel(ARRIVALS);
        let (bound, binding) = oneshot::channel();
        let (binds, bound_now) = watch::channel(true);
        let (asking, asked) = watch::channel(asked);
        let opening = Listening::<B>::open(self.clone(), asked, arrive, binds);
        tokio::spawn(async move {
            match opening.await {
                Ok((listening, events)) => {
                    let _ = bound.send(Ok(listening.current.subscribe()));
                    listening.run(events).await;
                }
                Err(why) => drop(bound.send(Err(why))),
            }
        });
        let current = binding.await.unwrap_or_else(|_| Err(Gone::Ended.into()))?;
        Ok(Endpoint { arrivals, current, bound: bound_now, asked: asking })
    }

    pub(super) async fn bound<B: Binds>(
        &self,
        asked: &B::Bind,
    ) -> Result<(Held, B::Descriptor), Error> {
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
    asked: watch::Receiver<B::Bind>,
    endpoint: B::Descriptor,
    arrive: mpsc::Sender<Arrived<B::Event>>,
    bound: watch::Sender<bool>,
    current: watch::Sender<(Held, B::Descriptor)>,
}

impl<B: Binds> Listening<B> {
    async fn open(
        handle: Handle,
        asked: watch::Receiver<B::Bind>,
        arrive: mpsc::Sender<Arrived<B::Event>>,
        bound: watch::Sender<bool>,
    ) -> Result<(Self, Events<B::Event>), Error> {
        let first = asked.borrow().clone();
        let (held, endpoint) = handle.bound::<B>(&first).await?;
        let current = watch::Sender::new((held.clone(), endpoint.clone()));
        let opened = Self { held, asked, endpoint, arrive, bound, current };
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

    async fn events(&self) -> Result<Events<B::Event>, Error> {
        self.held.ask(|line| B::listen(line, self.endpoint.clone())).await
    }

    async fn listen(&mut self, events: Events<B::Event>) {
        let mut opened = Ok(events);
        loop {
            let why = match opened {
                Ok(events) => self.pass_on(events).await,
                Err(why) => why,
            };
            ::log::debug!("an endpoint is gone: {why}");
            self.bound.send_replace(false);
            if let Err(why) = self.bind_again().await {
                ::log::debug!("an endpoint has ended: {why}");
                return;
            }
            opened = self.events().await;
            self.bound.send_replace(opened.is_ok());
        }
    }

    async fn pass_on(&mut self, mut events: Events<B::Event>) -> Error {
        loop {
            match events.next().await {
                Some(Ok(event)) => {
                    let _ = self.arrive.send((self.held.clone(), event)).await;
                }
                Some(Err(Error::Malformed(why))) => ::log::warn!("an arrival is malformed: {why}"),
                Some(Err(why)) => return over(why),
                None => return gone(ended()),
            }
        }
    }

    async fn bind_again(&mut self) -> Result<(), Gone> {
        let handle = self.held.handle.clone();
        let asked = self.asked.borrow().clone();
        let mut backoff = retrying();
        (self.held, self.endpoint) = loop {
            match handle.bound::<B>(&asked).await {
                Ok(bound) => break bound,
                Err(Error::Gone(Gone::Ended)) => return Err(Gone::Ended),
                Err(why) => ::log::warn!("binding again: {why}"),
            }
            tokio::time::sleep(backoff.wait()).await;
        };
        self.current.send_replace((self.held.clone(), self.endpoint.clone()));
        Ok(())
    }

    async fn close(&self) {
        self.held.close::<B>(self.endpoint.clone()).await;
    }
}

impl Held {
    pub(super) async fn close<B: Binds>(&self, endpoint: B::Descriptor) {
        let endpoint = Some(B::close(endpoint));
        let closing = self.ask(|line| async move {
            PacketClient::new(line).close(v1::CloseRequest { endpoint }).await
        });
        if let Err(why) = closing.await {
            ::log::debug!("closing an endpoint: {why}");
        }
    }
}

impl Endpoint<arngll::wire::Arngll> {
    pub async fn next(&mut self) -> Option<arngll::wire::ListenEvent> {
        self.arrivals.recv().await.map(|(_, event)| event)
    }

    pub async fn set_groups(&self, groups: Vec<Group>) -> Result<(), Error> {
        let (held, descriptor) = self.current();
        let endpoint = Some(descriptor.into());
        let wire: Vec<v1::arngll::Group> = groups.iter().copied().map(Into::into).collect();
        let asked = held.ask(|line| async move {
            let request = v1::SetGroupsRequest { endpoint, groups: wire };
            PacketClient::new(line).set_groups(request).await
        });
        asked.await?;
        self.asked.send_modify(|bind| bind.name.groups = groups);
        Ok(())
    }
}

impl<B: Binds> Endpoint<B> {
    pub fn bound(&self) -> watch::Receiver<bool> {
        self.bound.clone()
    }

    pub async fn close(self) {
        let Self { arrivals, mut bound, .. } = self;
        drop(arrivals);
        while bound.changed().await.is_ok() {}
    }

    pub(super) fn current(&self) -> (Held, B::Descriptor) {
        self.current.borrow().clone()
    }
}

impl<P: Calls> Endpoint<P> {
    pub async fn next(&mut self) -> Option<Arrival<P>> {
        let (held, event) = self.arrivals.recv().await?;
        Some(match event {
            ListenEvent::Ring(ring) => Arrival::Ring(Rung::new(held, ring)),
            ListenEvent::Received(packet) => Arrival::Packet(packet),
            ListenEvent::Dropped(count) => Arrival::Dropped(count),
            ListenEvent::PortChanged(port) => Arrival::PortChanged(port),
            ListenEvent::Unanswered(ringing) => Arrival::Unanswered(ringing),
            ListenEvent::Abandoned(ringing, cause) => Arrival::Abandoned(ringing, cause),
            ListenEvent::Refused(caller) => Arrival::Refused(caller),
            ListenEvent::Handed(ringing) => Arrival::Handed(ringing),
        })
    }
}

pub struct Rung<P: Calls> {
    pub(super) call: Option<Ringer<P>>,
    ring: Ring<P>,
}

pub(super) struct Ringer<P: Calls> {
    held: Held,
    ringing: Ringing<P>,
}

impl<P: Calls> Clone for Ringer<P> {
    fn clone(&self) -> Self {
        Self { held: self.held.clone(), ringing: self.ringing.clone() }
    }
}

impl<P: Calls> std::fmt::Debug for Rung<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.ring.fmt(f)
    }
}

impl<P: Calls> Rung<P> {
    pub(super) fn new(held: Held, ring: Ring<P>) -> Self {
        Self { call: Some(Ringer { held, ringing: ring.ringing.clone() }), ring }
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
            return Err(Error::from(Gone::Ended).into());
        };
        let outcome = call.clone().answer_apart(options).await;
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

type Answered<P> = Result<Result<Circuit<P>, NotConnected<P>>, Error>;

impl<P: Calls> Ringer<P> {
    async fn answer_apart(self, options: Settings<<P as Protocol>::Setting>) -> Answered<P> {
        let (answered, answer) = oneshot::channel();
        tokio::spawn(async move { answered.send(self.answer(options).await) });
        answer.await.unwrap_or_else(|_| Err(Gone::Ended.into()))
    }

    async fn answer(self, options: Settings<<P as Protocol>::Setting>) -> Answered<P> {
        let kind = Kind::of(&options);
        let answer = Answer::<P> { ringing: self.ringing, options };
        let request = v1::AnswerRequest { protocol: Some(P::answer(answer)) };
        let reply = self
            .held
            .ask(|line| async move { PacketClient::new(line).answer(request).await })
            .await?;
        let answered = reply.protocol.ok_or_else(|| Malformed::absent("answered.protocol"))?;
        Ok(match P::answered(answered)? {
            Outcome::Connected(connected) => Ok(Circuit::attach(self.held, connected, kind)),
            Outcome::Failed(cause) => Err(NotConnected::Failed(cause)),
        })
    }

    pub(super) async fn hand(self) -> Result<(), Error> {
        let request = v1::HandRequest { ringing: Some(P::hand(self.ringing)) };
        self.held
            .ask(|line| async move { PacketClient::new(line).hand(request).await })
            .await
            .map(drop)
    }

    async fn reject(self, clear: Option<P::Clear>) {
        let reject = Reject::<P> { call: Call::Ringing(self.ringing), clear };
        let _ = self.held.reject(reject).await;
    }
}
