// SPDX-License-Identifier: ISC

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::hash::Hash;
use std::num::NonZeroUsize;

use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot, watch};
use urf::packet::calls::{self, Bind, Cause};
use urf::packet::{self, Calls, Closed, Dialing, Gone, Rung};

use crate::linux;

mod endpoint;

pub(crate) trait Protocol: Calls {
    type Key: fmt::Display + fmt::Debug + Clone + Eq + Hash + Send + Sync + 'static;
    type Filter: fmt::Debug + Clone + Send + Sync + 'static;

    fn bind(name: &Self::Key) -> Bind<Self>;
    fn takes(filter: &Self::Filter, packet: &Self::Packet) -> Take;
    fn fallback(name: &Self::Key) -> Option<Self::Key>;
}

#[derive(Debug)]
pub(crate) struct Held<K, E> {
    names: HashMap<K, Holders<E>>,
}

#[derive(Debug)]
struct Holders<E> {
    endpoint: E,
    count: NonZeroUsize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Released<E> {
    Kept,
    Last(E),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Order(u64);

#[derive(Debug)]
pub(crate) struct Listeners<L>(BTreeMap<Order, L>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Take {
    Copy,
    Newest,
    Nothing,
}

#[derive(Debug)]
pub(crate) struct Receivers<R>(BTreeMap<Order, R>);

impl<K, E> Default for Held<K, E> {
    fn default() -> Self {
        Self { names: HashMap::new() }
    }
}

impl<K: Clone + Eq + Hash, E> Held<K, E> {
    pub(crate) fn share(&mut self, name: &K) -> bool {
        let Some(holders) = self.names.get_mut(name) else { return false };
        holders.count = holders.count.saturating_add(1);
        true
    }

    pub(crate) fn insert(&mut self, name: K, endpoint: E) {
        self.names.insert(name, Holders { endpoint, count: NonZeroUsize::MIN });
    }

    pub(crate) fn release(&mut self, name: &K) -> Released<E> {
        let Entry::Occupied(mut held) = self.names.entry(name.clone()) else {
            return Released::Kept;
        };
        match NonZeroUsize::new(held.get().count.get() - 1) {
            Some(count) => {
                held.get_mut().count = count;
                Released::Kept
            }
            None => Released::Last(held.remove().endpoint),
        }
    }

    pub(crate) fn endpoint(&self, name: &K) -> Option<&E> {
        self.names.get(name).map(|holders| &holders.endpoint)
    }
}

impl<L> Default for Listeners<L> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<L> Listeners<L> {
    pub(crate) fn insert(&mut self, order: Order, listener: L) {
        self.0.insert(order, listener);
    }

    pub(crate) fn newest(&self) -> Option<(Order, &L)> {
        self.0.last_key_value().map(|(&order, listener)| (order, listener))
    }

    pub(crate) fn forget(&mut self, order: Order) {
        self.0.remove(&order);
    }
}

impl<R> Default for Receivers<R> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<R> Receivers<R> {
    pub(crate) fn insert(&mut self, order: Order, receiver: R) {
        self.0.insert(order, receiver);
    }

    pub(crate) fn get(&self, order: Order) -> Option<&R> {
        self.0.get(&order)
    }

    pub(crate) fn get_mut(&mut self, order: Order) -> Option<&mut R> {
        self.0.get_mut(&order)
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&R) -> bool) {
        self.0.retain(|_, receiver| keep(receiver));
    }

    pub(crate) fn takers(&self, takes: impl Fn(&R) -> Take) -> Vec<Order> {
        let mut takers = Vec::new();
        let mut newest_taken = false;
        for (&order, receiver) in self.0.iter().rev() {
            match takes(receiver) {
                Take::Copy => takers.push(order),
                Take::Newest if !newest_taken => {
                    newest_taken = true;
                    takers.push(order);
                }
                Take::Newest | Take::Nothing => {}
            }
        }
        takers
    }
}

#[derive(Clone)]
pub(crate) struct Handle<P: Protocol> {
    commands: mpsc::UnboundedSender<Command<P>>,
}

pub(crate) struct Lease<P: Protocol> {
    name: P::Key,
    order: Order,
    commands: mpsc::UnboundedSender<Command<P>>,
}

pub(crate) struct Ring<P: Calls> {
    pub(crate) rung: Rung<P>,
    ended: oneshot::Receiver<Cause<P::Ended>>,
}

pub(crate) type Rings<P> = mpsc::UnboundedReceiver<Ring<P>>;

pub(crate) type Packets<P> = mpsc::UnboundedReceiver<<P as calls::Protocol>::Packet>;

struct Listener<P: Calls>(mpsc::UnboundedSender<Ring<P>>);

struct Receiver<P: Protocol> {
    filter: P::Filter,
    packets: mpsc::UnboundedSender<P::Packet>,
}

enum Register<P: Protocol> {
    Listener(Listener<P>),
    Receiver(Receiver<P>),
    Filter(P::Filter),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Origin<P: Protocol> {
    Held(P::Key),
    OwnEndpoint(P::Name),
}

enum Command<P: Protocol> {
    Hold { name: P::Key, reply: oneshot::Sender<Result<Order, Errno>> },
    Release { name: P::Key },
    Dial { from: Origin<P>, dial: P::Dial, reply: oneshot::Sender<Placed<P>> },
    Register { name: P::Key, order: Order, register: Register<P>, registered: oneshot::Sender<()> },
    Offer { name: P::Key, ring: Ring<P> },
}

type Placed<P> = Result<Dialing<P>, packet::Error>;

impl<P: Protocol> Handle<P> {
    pub(crate) fn start(packetd: watch::Receiver<Option<packet::Handle>>) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let offers = commands.downgrade();
        let names = Names { held: Held::default(), packetd, holds: 0, offers };
        tokio::spawn(names.run(received));
        Self { commands }
    }

    pub(crate) async fn hold(&self, name: P::Key) -> Result<Lease<P>, Errno> {
        let (reply, replied) = oneshot::channel();
        let hold = Command::Hold { name: name.clone(), reply };
        self.commands.send(hold).map_err(|_| Errno::NETDOWN)?;
        let order = replied.await.map_err(|_| Errno::NETDOWN)??;
        Ok(Lease { name, order, commands: self.commands.clone() })
    }

    pub(crate) async fn hold_instead(
        &self,
        lease: &mut Option<Lease<P>>,
        name: P::Key,
    ) -> Result<(), Errno> {
        if lease.as_ref().is_some_and(|held| held.name == name) {
            return Ok(());
        }
        let mut held = self.hold(name).await?;
        if let Some(released) = lease {
            held.order = released.order;
        }
        *lease = Some(held);
        Ok(())
    }

    pub(crate) async fn share(&self, lease: &Lease<P>) -> Result<Lease<P>, Errno> {
        self.hold(lease.name.clone()).await
    }

    pub(crate) async fn listen(&self, lease: &Lease<P>) -> Rings<P> {
        let (listener, rings) = mpsc::unbounded_channel();
        self.register(lease, Register::Listener(Listener(listener))).await;
        rings
    }

    pub(crate) async fn receive(&self, lease: &Lease<P>, filter: P::Filter) -> Packets<P> {
        let (packets, received) = mpsc::unbounded_channel();
        self.register(lease, Register::Receiver(Receiver { filter, packets })).await;
        received
    }

    pub(crate) async fn set_filter(&self, lease: &Lease<P>, filter: P::Filter) {
        self.register(lease, Register::Filter(filter)).await;
    }

    async fn register(&self, lease: &Lease<P>, register: Register<P>) {
        let (registered, done) = oneshot::channel();
        let name = lease.name.clone();
        let order = lease.order;
        if self.commands.send(Command::Register { name, order, register, registered }).is_ok() {
            let _ = done.await;
        }
    }

    pub(crate) async fn dial(&self, from: Origin<P>, dial: P::Dial) -> Placed<P> {
        let (reply, replied) = oneshot::channel();
        let asked = Command::Dial { from, dial, reply };
        self.commands.send(asked).map_err(|_| Gone::Ended)?;
        replied.await.map_err(|_| Gone::Ended)?
    }
}

impl<P: Calls> Listener<P> {
    fn ring(&self, ring: Ring<P>) -> Result<(), Box<Ring<P>>> {
        self.0.send(ring).map_err(|unheard| Box::new(unheard.0))
    }
}

impl<P: Calls> Ring<P> {
    pub(crate) async fn ended(&mut self) -> Closed<P> {
        match (&mut self.ended).await {
            Ok(cause) => Closed::Ended(cause),
            Err(_) => Closed::Gone(Gone::Ended),
        }
    }
}

impl<P: Protocol> Drop for Lease<P> {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Release { name: self.name.clone() });
    }
}

struct Names<P: Protocol> {
    held: Held<P::Key, endpoint::Handle<P>>,
    packetd: watch::Receiver<Option<packet::Handle>>,
    holds: u64,
    offers: mpsc::WeakUnboundedSender<Command<P>>,
}

impl<P: Protocol> Names<P> {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command<P>>) {
        while let Some(command) = commands.recv().await {
            match command {
                Command::Hold { name, reply } => {
                    let held = self.hold(name).await.map(|()| self.order());
                    let _ = reply.send(held);
                }
                Command::Release { name } => self.release(&name).await,
                Command::Dial { from, dial, reply } => self.dial(from, dial, reply),
                Command::Register { name, order, register, registered } => {
                    if let Some(endpoint) = self.held.endpoint(&name) {
                        endpoint.register(order, register, registered);
                    }
                }
                Command::Offer { name, ring } => match self.held.endpoint(&name) {
                    Some(endpoint) => endpoint.offer(ring),
                    None => ring.rung.reject(None).await,
                },
            }
        }
    }

    async fn hold(&mut self, name: P::Key) -> Result<(), Errno> {
        if self.held.share(&name) {
            return Ok(());
        }
        let Some(packetd) = self.packetd.borrow().clone() else { return Err(Errno::NETDOWN) };
        let endpoint = packetd.bind::<P>(<P as Protocol>::bind(&name)).await;
        let endpoint = endpoint.map_err(|why| linux::errno_of(&why))?;
        tracing::debug!("{name} held at packetd");
        let endpoint = endpoint::Handle::start(name.clone(), endpoint, self.offers.clone());
        self.held.insert(name, endpoint);
        Ok(())
    }

    fn order(&mut self) -> Order {
        self.holds += 1;
        Order(self.holds)
    }

    async fn release(&mut self, name: &P::Key) {
        if let Released::Last(endpoint) = self.held.release(name) {
            endpoint.close().await;
            tracing::debug!("{name} released at packetd");
        }
    }

    fn dial(&self, from: Origin<P>, dial: P::Dial, reply: oneshot::Sender<Placed<P>>) {
        match from {
            Origin::Held(name) => self.dial_from(&name, dial, reply),
            Origin::OwnEndpoint(name) => self.dial_apart(name, dial, reply),
        }
    }

    fn dial_from(&self, name: &P::Key, dial: P::Dial, reply: oneshot::Sender<Placed<P>>) {
        let Some(endpoint) = self.held.endpoint(name) else {
            let _ = reply.send(Err(Gone::Ended.into()));
            return;
        };
        endpoint.dial(dial, reply);
    }

    fn dial_apart(&self, name: P::Name, dial: P::Dial, reply: oneshot::Sender<Placed<P>>) {
        let packetd = self.packetd.borrow().clone();
        tokio::spawn(async move {
            let placed = match packetd {
                Some(packetd) => packetd.dial::<P>(name, dial).await,
                None => Err(Gone::Ended.into()),
            };
            let _ = reply.send(placed);
        });
    }
}

#[cfg(test)]
mod tests;
