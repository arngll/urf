// SPDX-License-Identifier: ISC

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroUsize;

use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot, watch};
use urf::packet::{self, Dialing, Gone, Rung};
use urf::types::{port, station};
use urf::wire::ax25;
use urf::wire::calls::{Ax25, Bind};

use crate::linux;

mod endpoint;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    pub(crate) address: station::Id,
    pub(crate) ports: Ports,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Ports {
    One(port::Name),
    Every,
}

#[derive(Debug)]
pub(crate) struct Held<E> {
    names: HashMap<Name, Holders<E>>,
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

impl<E> Default for Held<E> {
    fn default() -> Self {
        Self { names: HashMap::new() }
    }
}

impl<E> Held<E> {
    pub(crate) fn hold(&mut self, name: &Name) -> Holding {
        match self.names.get_mut(name) {
            Some(holders) => {
                holders.count = holders.count.saturating_add(1);
                Holding::Shared
            }
            None => Holding::Unheld,
        }
    }

    pub(crate) fn bound(&mut self, name: Name, endpoint: E) {
        self.names.insert(name, Holders { endpoint, count: NonZeroUsize::MIN });
    }

    pub(crate) fn release(&mut self, name: &Name) -> Released<E> {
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

    pub(crate) fn endpoint(&self, name: &Name) -> Option<&E> {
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

#[derive(Clone)]
pub(crate) struct Handle {
    commands: mpsc::UnboundedSender<Command>,
}

pub(crate) struct Lease {
    name: Name,
    order: Order,
    commands: mpsc::UnboundedSender<Command>,
}

pub(crate) type Rings = mpsc::UnboundedReceiver<Rung<Ax25>>;

struct Listener(mpsc::UnboundedSender<Rung<Ax25>>);

enum Command {
    Hold { name: Name, reply: oneshot::Sender<Result<Order, Errno>> },
    Release { name: Name },
    Dial { name: Name, dial: ax25::Dial, reply: oneshot::Sender<Placed> },
    Listen { name: Name, order: Order, listener: Listener, listening: oneshot::Sender<()> },
}

type Placed = Result<Dialing<Ax25>, packet::Error>;

impl Handle {
    pub(crate) fn start(packetd: watch::Receiver<Option<packet::Handle>>) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let names = Names { held: Held::default(), packetd, holds: 0 };
        tokio::spawn(names.run(received));
        Self { commands }
    }

    pub(crate) async fn hold(&self, name: Name) -> Result<Lease, Errno> {
        let (reply, replied) = oneshot::channel();
        let hold = Command::Hold { name: name.clone(), reply };
        self.commands.send(hold).map_err(|_| Errno::NETDOWN)?;
        let order = replied.await.map_err(|_| Errno::NETDOWN)??;
        Ok(Lease { name, order, commands: self.commands.clone() })
    }

    pub(crate) async fn share(&self, lease: &Lease) -> Result<Lease, Errno> {
        self.hold(lease.name.clone()).await
    }

    pub(crate) async fn listen(&self, lease: &Lease) -> Rings {
        let (listener, rings) = mpsc::unbounded_channel();
        let (listening, listened) = oneshot::channel();
        let (name, order, listener) = (lease.name.clone(), lease.order, Listener(listener));
        if self.commands.send(Command::Listen { name, order, listener, listening }).is_ok() {
            let _ = listened.await;
        }
        rings
    }

    pub(crate) async fn dial(&self, from: Name, dial: ax25::Dial) -> Placed {
        let (reply, replied) = oneshot::channel();
        let asked = Command::Dial { name: from, dial, reply };
        self.commands.send(asked).map_err(|_| Gone::Ended)?;
        replied.await.map_err(|_| Gone::Ended)?
    }
}

impl Listener {
    fn ring(&self, rung: Rung<Ax25>) -> Result<(), Box<Rung<Ax25>>> {
        self.0.send(rung).map_err(|unheard| Box::new(unheard.0))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Release { name: self.name.clone() });
    }
}

struct Names {
    held: Held<endpoint::Handle>,
    packetd: watch::Receiver<Option<packet::Handle>>,
    holds: u64,
}

impl Names {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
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

    async fn hold(&mut self, name: Name) -> Result<(), Errno> {
        if self.held.hold(&name) == Holding::Shared {
            return Ok(());
        }
        let Some(packetd) = self.packetd.borrow().clone() else { return Err(Errno::NETDOWN) };
        let endpoint = packetd.bind::<Ax25>(bind(&name)).await;
        let endpoint = endpoint.map_err(|why| linux::ax25::error(&why))?;
        tracing::debug!("{} held at packetd", name.address);
        self.held.bound(name, endpoint::Handle::start(endpoint));
        Ok(())
    }

    fn order(&mut self) -> Order {
        self.holds += 1;
        Order(self.holds)
    }

    async fn release(&mut self, name: &Name) {
        if let Released::Last(endpoint) = self.held.release(name) {
            endpoint.close().await;
            tracing::debug!("{} released at packetd", name.address);
        }
    }

    fn dial(&self, name: &Name, dial: ax25::Dial, reply: oneshot::Sender<Placed>) {
        let Some(endpoint) = self.held.endpoint(name) else {
            let _ = reply.send(Err(Gone::Ended.into()));
            return;
        };
        endpoint.dial(dial, reply);
    }
}

fn bind(name: &Name) -> Bind<Ax25> {
    let ports = match &name.ports {
        Ports::One(port) => vec![port.clone()],
        Ports::Every => Vec::new(),
    };
    let name = ax25::Name::new(name.address.into(), ports);
    Bind { name, backlog: None, answer_time: None }
}

#[cfg(test)]
mod tests;
