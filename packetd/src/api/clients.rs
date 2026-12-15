// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::metadata::MetadataMap;
use urf::wire::station::{Client, Instance};

use super::descriptor::{Descriptor, Minter, Names};
use super::{Number, Refused};
use crate::acks::Timer;
use crate::sync::{Mutex, MutexGuard};

pub(crate) const CLIENT_KEY: &str = "packet-client-bin";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Lapse {
    client: Number,
    contact: u64,
}

#[derive(Default)]
struct Registration {
    in_progress: usize,
    contact: u64,
    streams: CancellationToken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Registered {
    pub(crate) client: Client,
    pub(crate) resumed: bool,
}

struct Table {
    minter: Minter,
    last: Number,
    clients: BTreeMap<Number, Registration>,
}

impl Table {
    fn new(minter: Minter) -> Self {
        Self { minter, last: Number(0), clients: BTreeMap::new() }
    }

    fn next_number(&mut self) -> Number {
        self.last = Number(self.last.0 + 1);
        self.last
    }

    fn register(
        &mut self,
        resume: Option<&Client>,
    ) -> Result<(Registered, Option<Lapse>), Refused> {
        let resumed = match resume {
            Some(client) => {
                let client = self.minter.client_named(client)?;
                self.clients.get_mut(&client).map(|registration| {
                    std::mem::take(&mut registration.streams).cancel();
                    client
                })
            }
            None => None,
        };
        let client = resumed.unwrap_or_else(|| {
            let client = self.next_number();
            self.clients.insert(client, Registration::default());
            client
        });
        let registered =
            Registered { client: self.minter.client(client), resumed: resumed.is_some() };
        self.enter(client)?;
        Ok((registered, self.leave(client)))
    }

    fn enter(&mut self, client: Number) -> Result<CancellationToken, Refused> {
        let registration = self.clients.get_mut(&client).ok_or(Refused::NotRegistered)?;
        registration.in_progress += 1;
        registration.contact += 1;
        Ok(registration.streams.clone())
    }

    fn leave(&mut self, client: Number) -> Option<Lapse> {
        let registration = self.clients.get_mut(&client)?;
        registration.in_progress -= 1;
        (registration.in_progress == 0).then_some(Lapse { client, contact: registration.contact })
    }

    fn lapsed(&mut self, lapse: Lapse) -> bool {
        let out_of_contact = self
            .clients
            .get(&lapse.client)
            .is_some_and(|r| r.in_progress == 0 && r.contact == lapse.contact);
        out_of_contact && self.reap(lapse.client)
    }

    fn reap(&mut self, client: Number) -> bool {
        self.clients.remove(&client).is_some()
    }

    fn issue(&mut self, owner: Number) -> Result<Names, Refused> {
        if !self.clients.contains_key(&owner) {
            return Err(Refused::NotRegistered);
        }
        Ok(Names { number: self.next_number(), owner })
    }

    fn ours<D: Descriptor>(&self, client: Number, descriptor: &D) -> Result<Number, Refused> {
        let names = self.minter.named(descriptor)?;
        if names.owner == client { Ok(names.number) } else { Err(Refused::UnknownDescriptor) }
    }
}

struct Shared {
    table: Mutex<Table>,
    instance: Instance,
    grace: Duration,
    timer: Arc<dyn Timer>,
    reaped: mpsc::UnboundedSender<Number>,
    runtime: tokio::runtime::Handle,
}

#[derive(Clone)]
pub(crate) struct Handle(Arc<Shared>);

pub(crate) struct Contact {
    client: Number,
    streams: CancellationToken,
    clients: Handle,
}

pub(crate) fn start(
    minter: Minter,
    grace: Duration,
    timer: Arc<dyn Timer>,
) -> (Handle, mpsc::UnboundedReceiver<Number>) {
    let (reaped, reaping) = mpsc::unbounded_channel();
    let instance = minter.instance();
    let shared = Shared {
        table: Mutex::new(Table::new(minter)),
        instance,
        grace,
        timer,
        reaped,
        runtime: tokio::runtime::Handle::current(),
    };
    (Handle(Arc::new(shared)), reaping)
}

impl Handle {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.0.table.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn instance(&self) -> Instance {
        self.0.instance
    }

    pub(crate) fn grace(&self) -> Duration {
        self.0.grace
    }

    pub(crate) fn register(&self, resume: Option<&Client>) -> Result<Registered, Refused> {
        let (registered, lapse) = self.table().register(resume)?;
        self.wait(lapse);
        Ok(registered)
    }

    pub(crate) fn unregister(&self, metadata: &MetadataMap) -> Result<(), Refused> {
        let client = client_in(metadata)?;
        let mut table = self.table();
        let client = table.minter.client_named(&client)?;
        if table.reap(client) {
            let _ = self.0.reaped.send(client);
        }
        Ok(())
    }

    pub(crate) fn contact(&self, metadata: &MetadataMap) -> Result<Contact, Refused> {
        let client = client_in(metadata)?;
        let mut table = self.table();
        let client = table.minter.client_named(&client)?;
        let streams = table.enter(client)?;
        Ok(Contact { client, streams, clients: self.clone() })
    }

    pub(crate) fn issue(&self, owner: Number) -> Result<Names, Refused> {
        self.table().issue(owner)
    }

    pub(crate) fn name<D: Descriptor>(&self, names: Names) -> D {
        self.table().minter.name(names)
    }

    fn wait(&self, lapse: Option<Lapse>) {
        let Some(lapse) = lapse else { return };
        let clients = Arc::downgrade(&self.0);
        let (timer, grace) = (Arc::clone(&self.0.timer), self.0.grace);
        self.0.runtime.spawn(async move {
            timer.elapse(grace).await;
            let Some(clients) = clients.upgrade().map(Handle) else { return };
            if clients.table().lapsed(lapse) {
                let _ = clients.0.reaped.send(lapse.client);
            }
        });
    }
}

impl Contact {
    pub(crate) fn client(&self) -> Number {
        self.client
    }

    pub(crate) fn ours<D: Descriptor>(&self, descriptor: &D) -> Result<Number, Refused> {
        self.clients.table().ours(self.client, descriptor)
    }

    pub(crate) fn stream(&self) -> CancellationToken {
        self.streams.child_token()
    }
}

impl Drop for Contact {
    fn drop(&mut self) {
        let lapse = self.clients.table().leave(self.client);
        self.clients.wait(lapse);
    }
}

fn client_in(metadata: &MetadataMap) -> Result<Client, Refused> {
    let value = metadata.get_bin(CLIENT_KEY).ok_or(Refused::NotRegistered)?;
    let bytes: Bytes = value.to_bytes().map_err(|_| Refused::UnknownDescriptor)?;
    Client::new(bytes).ok_or(Refused::UnknownDescriptor)
}

#[cfg(test)]
mod tests;
