// SPDX-License-Identifier: ISC

use std::sync::Arc;

use urf::packet::calls::{
    Circuit, CircuitStatus, Connected, Dialed, DialedStatus, Outcome, Ringing, RingingStatus,
};

use super::circuit::{self, Up};
use super::descriptor::{Descriptor, Names};
use super::dialing::Asked;
use super::rings::Rings;
use super::shelf::Shelf;
use super::{Number, Refused, clients, dialing, ringing};
use crate::switch;
use crate::sync::{Mutex, MutexGuard};

pub(crate) struct Table<P: Rings> {
    clients: clients::Handle,
    switch: switch::Handle,
    ringing: Mutex<Shelf<Ringing<P>, ringing::Handle<P>>>,
    dialed: Mutex<Shelf<Dialed<P>, dialing::Handle<P>>>,
    circuits: Mutex<Shelf<Circuit<P>, circuit::Handle<P>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn all<D: Descriptor, T: Clone>(shelf: &Mutex<Shelf<D, T>>) -> Vec<(Names, T)> {
    locked(shelf).all().map(|(names, held)| (names, held.clone())).collect()
}

impl<P: Rings> Table<P> {
    pub(crate) fn new(clients: clients::Handle, switch: switch::Handle) -> Self {
        Self {
            clients,
            switch,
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

    pub(crate) fn became(&self, call: Number) -> bool {
        locked(&self.circuits).all().any(|(_, circuit)| circuit.call() == call)
    }

    pub(crate) fn forget_circuit(&self, number: Number) {
        let _ = locked(&self.circuits).take(number);
    }

    pub(crate) fn let_go(&self, unread: &Outcome<P>) {
        if let Outcome::Connected(connected) = unread {
            self.forget_circuit(Number(connected.number));
        }
    }

    pub(crate) fn connect(
        self: &Arc<Self>,
        call: Names,
        established: P::Established,
        up: Up,
    ) -> Result<Connected<P>, Refused> {
        let (handle, mailbox) = circuit::mailbox(call.number);
        let (circuit, number) = self.hold(&self.circuits, call.owner, handle)?;
        let (switch, table) = (self.switch.clone(), Arc::downgrade(self));
        let setup = circuit::Setup { number, up, mailbox, switch, table };
        circuit::start(setup, &established);
        Ok(Connected { circuit, number: number.0, established })
    }

    fn own<D: Descriptor>(&self, client: Option<Number>, names: Names) -> Option<D> {
        (Some(names.owner) == client).then(|| self.clients.name(names))
    }

    pub(crate) fn all_dialed(&self, client: Option<Number>) -> Vec<DialedStatus<P>> {
        let described = |(names, call): (Names, dialing::Handle<P>)| {
            let Asked { source, dial } = call.asked();
            let (number, dialed) = (names.number.0, self.own(client, names));
            DialedStatus {
                number,
                dialed,
                source: *source,
                dial: dial.clone(),
                since: call.since(),
            }
        };
        all(&self.dialed).into_iter().map(described).collect()
    }

    pub(crate) fn all_ringing(
        &self,
        client: Option<Number>,
    ) -> Vec<(Option<Number>, RingingStatus<P>)> {
        let described = |(names, call): (Names, ringing::Handle<P>)| {
            let status = RingingStatus {
                number: names.number.0,
                ringing: self.own(client, names),
                caller: call.rang().caller.clone(),
                since: call.rang().since,
            };
            (call.endpoint(), status)
        };
        all(&self.ringing).into_iter().map(described).collect()
    }

    pub(crate) async fn all_circuits(&self, client: Option<Number>) -> Vec<CircuitStatus<P>> {
        let mut circuits = Vec::new();
        for (names, circuit) in all(&self.circuits) {
            if let Ok(status) = circuit.status().await {
                circuits.push(CircuitStatus { circuit: self.own(client, names), ..status });
            }
        }
        circuits
    }

    pub(crate) fn reap(&self, client: Number) {
        locked(&self.dialed).reap(client);
        locked(&self.circuits).reap(client);
    }
}

#[cfg(test)]
mod tests;
