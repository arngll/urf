// SPDX-License-Identifier: ISC

mod descriptor;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use urf::listen::Connection;

use crate::acks::Timer;
use descriptor::Minter;
pub(crate) use descriptor::{Instance, Key, Kind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Number(pub(crate) u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    NotRegistered,
    UnknownDescriptor,
    StaleInstance,
    Stopping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    Forgotten,
    StaleInstance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Registered {
    pub(crate) client: Vec<u8>,
    pub(crate) resumed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lapse {
    client: Number,
    epoch: u64,
}

struct Client {
    acting: Option<Connection>,
    epoch: u64,
}

pub(crate) struct Table {
    minter: Minter,
    next: u64,
    clients: BTreeMap<Number, Client>,
    acting: BTreeMap<Connection, Number>,
}

impl Table {
    pub(crate) fn new(instance: Instance, key: Key) -> Self {
        Self {
            minter: Minter::new(instance, key),
            next: 1,
            clients: BTreeMap::new(),
            acting: BTreeMap::new(),
        }
    }

    fn issue(&mut self) -> Number {
        let number = Number(self.next);
        self.next += 1;
        number
    }

    pub(crate) fn register(
        &mut self,
        on: Connection,
        resume: Option<&[u8]>,
    ) -> Result<(Registered, Option<Lapse>), Refused> {
        let (client, resumed) = match resume {
            Some(descriptor) => (self.resumable(descriptor)?, true),
            None => (self.new_client(), false),
        };
        let lapse = self.act(on, client);
        let client = self.minter.mint(Kind::Client, client, client);
        Ok((Registered { client, resumed }, lapse))
    }

    fn new_client(&mut self) -> Number {
        let client = self.issue();
        self.clients.insert(client, Client { acting: None, epoch: 0 });
        client
    }

    fn resumable(&self, descriptor: &[u8]) -> Result<Number, Refused> {
        let read = self.minter.read(Kind::Client, descriptor)?;
        self.clients
            .contains_key(&read.number)
            .then_some(read.number)
            .ok_or(Refused::UnknownDescriptor)
    }

    fn act(&mut self, on: Connection, client: Number) -> Option<Lapse> {
        let lapse = self
            .acting
            .insert(on, client)
            .filter(|was| *was != client)
            .and_then(|was| self.lose(was));
        let entry = self.clients.get_mut(&client)?;
        entry.epoch += 1;
        if let Some(before) = entry.acting.replace(on).filter(|before| *before != on) {
            self.acting.remove(&before);
        }
        lapse
    }

    fn lose(&mut self, client: Number) -> Option<Lapse> {
        let entry = self.clients.get_mut(&client)?;
        entry.acting = None;
        entry.epoch += 1;
        Some(Lapse { client, epoch: entry.epoch })
    }

    pub(crate) fn connection_lost(&mut self, on: Connection) -> Option<Lapse> {
        let client = self.acting.remove(&on)?;
        self.lose(client)
    }

    pub(crate) fn lapsed(&mut self, lapse: Lapse) -> bool {
        let reaped = self
            .clients
            .get(&lapse.client)
            .is_some_and(|entry| entry.acting.is_none() && entry.epoch == lapse.epoch);
        if reaped {
            self.reap(lapse.client);
        }
        reaped
    }

    fn reap(&mut self, client: Number) {
        self.clients.remove(&client);
        self.acting.retain(|_, acting| *acting != client);
    }

    pub(crate) fn unregister(&mut self, descriptor: &[u8]) -> Result<(), Refused> {
        match self.minter.read(Kind::Client, descriptor) {
            Ok(read) => {
                self.reap(read.number);
                Ok(())
            }
            Err(Refused::StaleInstance) => Ok(()),
            Err(refused) => Err(refused),
        }
    }

    pub(crate) fn client_of(&self, on: Connection) -> Result<Number, Refused> {
        self.acting.get(&on).copied().ok_or(Refused::NotRegistered)
    }

    pub(crate) fn close(
        &self,
        on: Connection,
        kind: Kind,
        descriptor: &[u8],
    ) -> Result<Found, Refused> {
        let client = self.client_of(on)?;
        match self.minter.read(kind, descriptor) {
            Err(Refused::StaleInstance) => Ok(Found::StaleInstance),
            Err(refused) => Err(refused),
            Ok(read) if read.owner != client => Err(Refused::UnknownDescriptor),
            Ok(_) => Ok(Found::Forgotten),
        }
    }

    #[cfg(test)]
    pub(crate) fn issue_forgotten(&mut self, owner: Number, kind: Kind) -> Vec<u8> {
        let number = self.issue();
        self.minter.mint(kind, number, owner)
    }
}

type Reply<T> = oneshot::Sender<Result<T, Refused>>;

enum Command {
    Register { on: Connection, resume: Option<Vec<u8>>, reply: Reply<Registered> },
    Unregister { client: Vec<u8>, reply: Reply<()> },
    Close { on: Connection, kind: Kind, descriptor: Vec<u8>, reply: Reply<Found> },
    ConnectionLost(Connection),
    Lapsed(Lapse),
}

#[derive(Clone)]
pub(crate) struct Handle {
    commands: mpsc::UnboundedSender<Command>,
    instance: Instance,
    grace: Duration,
}

pub(crate) fn start(
    instance: Instance,
    key: Key,
    grace: Duration,
    timer: Arc<dyn Timer>,
) -> Handle {
    let (commands, mailbox) = mpsc::unbounded_channel();
    let owner =
        Owner { table: Table::new(instance, key), commands: commands.downgrade(), grace, timer };
    tokio::spawn(owner.run(mailbox));
    Handle { commands, instance, grace }
}

struct Owner {
    table: Table,
    commands: mpsc::WeakUnboundedSender<Command>,
    grace: Duration,
    timer: Arc<dyn Timer>,
}

impl Owner {
    async fn run(mut self, mut mailbox: mpsc::UnboundedReceiver<Command>) {
        while let Some(command) = mailbox.recv().await {
            self.obey(command);
        }
    }

    fn obey(&mut self, command: Command) {
        match command {
            Command::Register { on, resume, reply } => {
                let registered =
                    self.table.register(on, resume.as_deref()).map(|(registered, lapse)| {
                        self.wait(lapse);
                        registered
                    });
                let _ = reply.send(registered);
            }
            Command::Unregister { client, reply } => {
                let _ = reply.send(self.table.unregister(&client));
            }
            Command::Close { on, kind, descriptor, reply } => {
                let _ = reply.send(self.table.close(on, kind, &descriptor));
            }
            Command::ConnectionLost(on) => {
                let lapse = self.table.connection_lost(on);
                self.wait(lapse);
            }
            Command::Lapsed(lapse) => {
                self.table.lapsed(lapse);
            }
        }
    }

    fn wait(&self, lapse: Option<Lapse>) {
        let (Some(lapse), Some(commands)) = (lapse, self.commands.upgrade()) else {
            return;
        };
        let (timer, grace) = (Arc::clone(&self.timer), self.grace);
        tokio::spawn(async move {
            timer.elapse(grace).await;
            let _ = commands.send(Command::Lapsed(lapse));
        });
    }
}

impl Handle {
    pub(crate) fn instance(&self) -> Instance {
        self.instance
    }

    pub(crate) fn grace(&self) -> Duration {
        self.grace
    }

    async fn ask<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, Refused> {
        let (reply, answer) = oneshot::channel();
        self.commands.send(command(reply)).map_err(|_| Refused::Stopping)?;
        answer.await.unwrap_or(Err(Refused::Stopping))
    }

    pub(crate) async fn register(
        &self,
        on: Connection,
        resume: Option<Vec<u8>>,
    ) -> Result<Registered, Refused> {
        self.ask(|reply| Command::Register { on, resume, reply }).await
    }

    pub(crate) async fn unregister(&self, client: Vec<u8>) -> Result<(), Refused> {
        self.ask(|reply| Command::Unregister { client, reply }).await
    }

    pub(crate) async fn close(
        &self,
        on: Connection,
        kind: Kind,
        descriptor: Vec<u8>,
    ) -> Result<Found, Refused> {
        self.ask(|reply| Command::Close { on, kind, descriptor, reply }).await
    }

    pub(crate) fn connection_lost(&self, on: Connection) {
        let _ = self.commands.send(Command::ConnectionLost(on));
    }
}

#[cfg(test)]
mod tests;
