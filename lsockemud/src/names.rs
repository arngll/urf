// SPDX-License-Identifier: ISC

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::hash::Hash;
use std::num::NonZeroUsize;

use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot, watch};
use urf::packet::{self, Calls, Dialing, Gone, Rung};
use urf::wire::calls::Bind;

mod endpoint;

pub(crate) trait Protocol: Calls {
    type Key: fmt::Display + fmt::Debug + Clone + Eq + Hash + Send + Sync + 'static;

    fn bind(name: &Self::Key) -> Bind<Self>;
    fn error(why: &packet::Error) -> Errno;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holding {
    Shared,
    Unheld,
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

#[cfg_attr(not(test), expect(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Take {
    Copy,
    First,
    Nothing,
}

#[cfg_attr(not(test), expect(dead_code))]
#[derive(Debug)]
pub(crate) struct Receivers<R>(BTreeMap<Order, R>);

impl<K, E> Default for Held<K, E> {
    fn default() -> Self {
        Self { names: HashMap::new() }
    }
}

impl<K: Clone + Eq + Hash, E> Held<K, E> {
    pub(crate) fn hold(&mut self, name: &K) -> Holding {
        match self.names.get_mut(name) {
            Some(holders) => {
                holders.count = holders.count.saturating_add(1);
                Holding::Shared
            }
            None => Holding::Unheld,
        }
    }

    pub(crate) fn bound(&mut self, name: K, endpoint: E) {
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
    pub(crate) fn listen(&mut self, order: Order, listener: L) {
        self.0.insert(order, listener);
    }

    pub(crate) fn taker(&self) -> Option<(Order, &L)> {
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

#[cfg_attr(not(test), expect(dead_code))]
impl<R> Receivers<R> {
    pub(crate) fn receive(&mut self, order: Order, receiver: R) {
        self.0.insert(order, receiver);
    }

    pub(crate) fn get(&self, order: Order) -> Option<&R> {
        self.0.get(&order)
    }

    pub(crate) fn get_mut(&mut self, order: Order) -> Option<&mut R> {
        self.0.get_mut(&order)
    }

    pub(crate) fn forget(&mut self, order: Order) {
        self.0.remove(&order);
    }

    pub(crate) fn takers(&self, takes: impl Fn(&R) -> Take) -> Vec<Order> {
        let mut takers = Vec::new();
        let mut first_taken = false;
        for (&order, receiver) in self.0.iter().rev() {
            match takes(receiver) {
                Take::Copy => takers.push(order),
                Take::First if !first_taken => {
                    first_taken = true;
                    takers.push(order);
                }
                Take::First | Take::Nothing => {}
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

pub(crate) type Rings<P> = mpsc::UnboundedReceiver<Rung<P>>;

struct Listener<P: Calls>(mpsc::UnboundedSender<Rung<P>>);

enum Command<P: Protocol> {
    Hold { name: P::Key, reply: oneshot::Sender<Result<Order, Errno>> },
    Release { name: P::Key },
    Dial { name: P::Key, dial: P::Dial, reply: oneshot::Sender<Placed<P>> },
    Listen { name: P::Key, order: Order, listener: Listener<P>, listening: oneshot::Sender<()> },
}

type Placed<P> = Result<Dialing<P>, packet::Error>;

impl<P: Protocol> Handle<P> {
    pub(crate) fn start(packetd: watch::Receiver<Option<packet::Handle>>) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let names = Names { held: Held::default(), packetd, holds: 0 };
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

    pub(crate) async fn share(&self, lease: &Lease<P>) -> Result<Lease<P>, Errno> {
        self.hold(lease.name.clone()).await
    }

    pub(crate) async fn listen(&self, lease: &Lease<P>) -> Rings<P> {
        let (listener, rings) = mpsc::unbounded_channel();
        let (listening, listened) = oneshot::channel();
        let (name, order, listener) = (lease.name.clone(), lease.order, Listener(listener));
        if self.commands.send(Command::Listen { name, order, listener, listening }).is_ok() {
            let _ = listened.await;
        }
        rings
    }

    pub(crate) async fn dial(&self, from: P::Key, dial: P::Dial) -> Placed<P> {
        let (reply, replied) = oneshot::channel();
        let asked = Command::Dial { name: from, dial, reply };
        self.commands.send(asked).map_err(|_| Gone::Ended)?;
        replied.await.map_err(|_| Gone::Ended)?
    }
}

impl<P: Calls> Listener<P> {
    fn ring(&self, rung: Rung<P>) -> Result<(), Box<Rung<P>>> {
        self.0.send(rung).map_err(|unheard| Box::new(unheard.0))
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
                Command::Dial { name, dial, reply } => self.dial(&name, dial, reply),
                Command::Listen { name, order, listener, listening } => {
                    if let Some(endpoint) = self.held.endpoint(&name) {
                        endpoint.listen(order, listener, listening);
                    }
                }
            }
        }
    }

    async fn hold(&mut self, name: P::Key) -> Result<(), Errno> {
        if self.held.hold(&name) == Holding::Shared {
            return Ok(());
        }
        let Some(packetd) = self.packetd.borrow().clone() else { return Err(Errno::NETDOWN) };
        let endpoint = packetd.bind::<P>(<P as Protocol>::bind(&name)).await;
        let endpoint = endpoint.map_err(|why| P::error(&why))?;
        tracing::debug!("{name} held at packetd");
        self.held.bound(name, endpoint::Handle::start(endpoint));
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

    fn dial(&self, name: &P::Key, dial: P::Dial, reply: oneshot::Sender<Placed<P>>) {
        let Some(endpoint) = self.held.endpoint(name) else {
            let _ = reply.send(Err(Gone::Ended.into()));
            return;
        };
        endpoint.dial(dial, reply);
    }
}

#[cfg(test)]
mod tests;
