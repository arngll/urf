// SPDX-License-Identifier: ISC

use std::sync::Arc;

use urf::wire::calls::{Circuit, Connected, Dialed, Ringing};

use super::circuit::{self, Up};
use super::descriptor::Descriptor;
use super::rings::Rings;
use super::shelf::Shelf;
use super::{Number, Refused, clients, dialing, ringing};
use crate::acks::Timer;
use crate::sync::{Mutex, MutexGuard};

pub(crate) struct Table<P: Rings> {
    retention: Arc<dyn Timer>,
    clients: clients::Handle,
    ringing: Mutex<Shelf<Ringing<P>, ringing::Handle<P>>>,
    dialed: Mutex<Shelf<Dialed<P>, dialing::Handle<P>>>,
    circuits: Mutex<Shelf<Circuit<P>, circuit::Handle<P>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl<P: Rings> Table<P> {
    pub(crate) fn new(clients: clients::Handle, retention: Arc<dyn Timer>) -> Self {
        Self {
            retention,
            clients,
            ringing: Mutex::default(),
            dialed: Mutex::default(),
            circuits: Mutex::default(),
        }
    }

    fn hold<D: Descriptor, T>(
        &self,
        shelf: &Mutex<Shelf<D, T>>,
        owner: Number,
        held: T,
    ) -> Result<(D, Number), Refused> {
        let mut shelf = locked(shelf);
        let names = self.clients.issue(owner)?;
        shelf.put(names, held);
        Ok((self.clients.name(names), names.number))
    }

    pub(crate) fn ring(
        &self,
        owner: Number,
        call: ringing::Handle<P>,
    ) -> Result<(Ringing<P>, Number), Refused> {
        self.hold(&self.ringing, owner, call)
    }

    pub(crate) fn ringing(&self, number: Number) -> Result<ringing::Handle<P>, Refused> {
        locked(&self.ringing).get(number).cloned()
    }

    pub(crate) fn forget_ringing(&self, number: Number) {
        let _ = locked(&self.ringing).take(number);
    }

    pub(crate) fn dial(
        &self,
        owner: Number,
        call: dialing::Handle<P>,
    ) -> Result<(Dialed<P>, Number), Refused> {
        self.hold(&self.dialed, owner, call)
    }

    pub(crate) fn dialed(&self, number: Number) -> Result<dialing::Handle<P>, Refused> {
        locked(&self.dialed).get(number).cloned()
    }

    pub(crate) fn forget_dialed(&self, number: Number) {
        let _ = locked(&self.dialed).take(number);
    }

    pub(crate) fn circuit(&self, number: Number) -> Result<circuit::Handle<P>, Refused> {
        locked(&self.circuits).get(number).cloned()
    }

    pub(crate) fn forget_circuit(&self, number: Number) {
        let _ = locked(&self.circuits).take(number);
    }

    pub(crate) fn connect(
        self: &Arc<Self>,
        owner: Number,
        established: P::Established,
        up: Up,
    ) -> Result<Connected<P>, Refused> {
        let (handle, mailbox) = circuit::mailbox();
        let (circuit, number) = self.hold(&self.circuits, owner, handle)?;
        let (table, retention) = (Arc::downgrade(self), Arc::clone(&self.retention));
        let setup = circuit::Setup { number, up, mailbox, table, retention };
        circuit::start(setup, &established);
        Ok(Connected { circuit, number: number.0, established })
    }

    pub(crate) fn reap(&self, client: Number) {
        locked(&self.dialed).reap(client);
        locked(&self.circuits).reap(client);
    }
}
