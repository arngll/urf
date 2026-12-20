// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::num::NonZeroUsize;

use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot, watch};
use urf::packet::{self, Endpoint};
use urf::types::{port, station};
use urf::wire::ax25;
use urf::wire::calls::{Ax25, Bind};

use crate::linux;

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

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn endpoint(&self, name: &Name) -> Option<&E> {
        self.names.get(name).map(|holders| &holders.endpoint)
    }
}

#[derive(Clone)]
pub(crate) struct Handle {
    commands: mpsc::UnboundedSender<Command>,
}

pub(crate) struct Lease {
    name: Name,
    commands: mpsc::UnboundedSender<Command>,
}

enum Command {
    Hold { name: Name, reply: oneshot::Sender<Result<(), Errno>> },
    Release { name: Name },
}

impl Handle {
    pub(crate) fn start(packetd: watch::Receiver<Option<packet::Handle>>) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let names = Names { held: Held::default(), packetd };
        tokio::spawn(names.run(received));
        Self { commands }
    }

    pub(crate) async fn hold(&self, name: Name) -> Result<Lease, Errno> {
        let (reply, replied) = oneshot::channel();
        let hold = Command::Hold { name: name.clone(), reply };
        self.commands.send(hold).map_err(|_| Errno::NETDOWN)?;
        replied.await.map_err(|_| Errno::NETDOWN)??;
        Ok(Lease { name, commands: self.commands.clone() })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Release { name: self.name.clone() });
    }
}

struct Names {
    held: Held<Endpoint<Ax25>>,
    packetd: watch::Receiver<Option<packet::Handle>>,
}

impl Names {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        while let Some(command) = commands.recv().await {
            match command {
                Command::Hold { name, reply } => {
                    let _ = reply.send(self.hold(name).await);
                }
                Command::Release { name } => self.release(&name),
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
        self.held.bound(name, endpoint);
        Ok(())
    }

    fn release(&mut self, name: &Name) {
        if let Released::Last(endpoint) = self.held.release(name) {
            tracing::debug!("{} released at packetd", name.address);
            drop(endpoint);
        }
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
