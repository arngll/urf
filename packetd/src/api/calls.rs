// SPDX-License-Identifier: ISC

use std::sync::Arc;

use jiff::Timestamp;
use tokio_util::sync::CancellationToken;
use urf::wire::calls::{
    Circuit, CircuitStatus, Connected, Dialed, DialedStatus, Ringing, RingingStatus,
};

use super::circuit::{self, Up};
use super::descriptor::{Descriptor, Names};
use super::dialing::Asked;
use super::rings::Rings;
use super::shelf::Shelf;
use super::{Number, Refused, clients, dialing, ringing};
use crate::acks::Timer;
use crate::sync::{Mutex, MutexGuard};

#[derive(Clone)]
pub(crate) struct Underway {
    since: Timestamp,
    over: CancellationToken,
}

impl Underway {
    pub(crate) fn begin() -> Self {
        Self { since: Timestamp::now(), over: CancellationToken::new() }
    }

    pub(crate) fn end(&self) {
        self.over.cancel();
    }

    pub(crate) fn since(&self) -> Option<Timestamp> {
        (!self.over.is_cancelled()).then_some(self.since)
    }
}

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

fn all<D: Descriptor, T: Clone>(shelf: &Mutex<Shelf<D, T>>) -> Vec<(Names, T)> {
    locked(shelf).all().map(|(names, held)| (names, held.clone())).collect()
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

    pub(crate) fn became(&self, call: Number) -> bool {
        locked(&self.circuits).all().any(|(_, circuit)| circuit.call() == call)
    }

    pub(crate) fn forget_circuit(&self, number: Number) {
        let _ = locked(&self.circuits).take(number);
    }

    pub(crate) fn connect(
        self: &Arc<Self>,
        call: Names,
        established: P::Established,
        up: Up,
    ) -> Result<Connected<P>, Refused> {
        let (handle, mailbox) = circuit::mailbox(call.number);
        let (circuit, number) = self.hold(&self.circuits, call.owner, handle)?;
        let (table, retention) = (Arc::downgrade(self), Arc::clone(&self.retention));
        let setup = circuit::Setup { number, up, mailbox, table, retention };
        circuit::start(setup, &established);
        Ok(Connected { circuit, number: number.0, established })
    }

    fn own<D: Descriptor>(&self, client: Number, names: Names) -> Option<D> {
        (names.owner == client).then(|| self.clients.name(names))
    }

    pub(crate) fn all_dialed(&self, client: Number) -> Vec<DialedStatus<P>> {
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

    pub(crate) fn all_ringing(&self, client: Number) -> Vec<(Number, RingingStatus<P>)> {
        let described = |(names, call): (Names, ringing::Handle<P>)| {
            let (caller, since) = call.underway()?;
            let ringing = self.own(client, names);
            let status = RingingStatus { number: names.number.0, ringing, caller, since };
            Some((call.endpoint(), status))
        };
        all(&self.ringing).into_iter().filter_map(described).collect()
    }

    pub(crate) async fn all_circuits(&self, client: Number) -> Vec<CircuitStatus<P>> {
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
