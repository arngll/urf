// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::metadata::MetadataMap;
use urf::wire::station::{CLIENT_KEY, Client, Instance};

use super::descriptor::{Descriptor, Minter, Names};
use super::{Number, Refused};
use crate::sync::{Mutex, MutexGuard};

struct Table {
    minter: Minter,
    last: Number,
    clients: BTreeMap<Number, CancellationToken>,
}

impl Table {
    fn new(minter: Minter) -> Self {
        Self { minter, last: Number(0), clients: BTreeMap::new() }
    }

    fn next_number(&mut self) -> Number {
        self.last = Number(self.last.0 + 1);
        self.last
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
    ended: mpsc::UnboundedSender<Number>,
}

#[derive(Clone)]
pub(crate) struct Handle(Arc<Shared>);

pub(crate) struct Registration {
    number: Number,
    client: Client,
    clients: Handle,
}

pub(crate) struct Contact {
    client: Number,
    ended: CancellationToken,
    clients: Handle,
}

pub(crate) fn start(minter: Minter) -> (Handle, mpsc::UnboundedReceiver<Number>) {
    let (ended, ending) = mpsc::unbounded_channel();
    let instance = minter.instance();
    let shared = Shared { table: Mutex::new(Table::new(minter)), instance, ended };
    (Handle(Arc::new(shared)), ending)
}

impl Handle {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.0.table.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn instance(&self) -> Instance {
        self.0.instance
    }

    pub(crate) fn register(&self) -> Registration {
        let mut table = self.table();
        let number = table.next_number();
        table.clients.insert(number, CancellationToken::new());
        Registration { number, client: table.minter.client(number), clients: self.clone() }
    }

    pub(crate) fn contact(&self, metadata: &MetadataMap) -> Result<Contact, Refused> {
        let client = client_in(metadata)?;
        let table = self.table();
        let client = table.minter.client_named(&client)?;
        let ended = table.clients.get(&client).ok_or(Refused::NotRegistered)?.clone();
        Ok(Contact { client, ended, clients: self.clone() })
    }

    pub(crate) fn issue(&self, owner: Number) -> Result<Names, Refused> {
        self.table().issue(owner)
    }

    pub(crate) fn name<D: Descriptor>(&self, names: Names) -> D {
        self.table().minter.name(names)
    }
}

impl Registration {
    pub(crate) fn client(&self) -> &Client {
        &self.client
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(ended) = self.clients.table().clients.remove(&self.number) {
            ended.cancel();
        }
        let _ = self.clients.0.ended.send(self.number);
    }
}

impl Contact {
    pub(crate) fn client(&self) -> Number {
        self.client
    }

    pub(crate) fn ours<D: Descriptor>(&self, descriptor: &D) -> Result<Number, Refused> {
        self.clients.table().ours(self.client, descriptor)
    }

    pub(crate) fn ended(&self) -> CancellationToken {
        self.ended.clone()
    }
}

fn client_in(metadata: &MetadataMap) -> Result<Client, Refused> {
    let value = metadata.get_bin(CLIENT_KEY).ok_or(Refused::NotRegistered)?;
    let bytes: Bytes = value.to_bytes().map_err(|_| Refused::UnknownDescriptor)?;
    Client::new(bytes).ok_or(Refused::UnknownDescriptor)
}

#[cfg(test)]
mod tests;
