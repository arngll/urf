// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use urf::wire::calls::{Circuit, Connected, Protocol, Ringing};

use super::descriptor::{Descriptor, Spoken};
use super::ringing;
use super::shelf::Shelf;
use super::{Number, Refused, clients};
use crate::session::{Received, Session};
use crate::sync::{Mutex, MutexGuard};

pub(crate) struct Table<P: Protocol> {
    clients: clients::Handle,
    ringing: Mutex<Shelf<Ringing<P>, ringing::Handle<P>>>,
    circuits: Mutex<Shelf<Circuit<P>, Up>>,
}

#[expect(dead_code)]
pub(crate) struct Up {
    pub(crate) session: Session,
    pub(crate) heard: VecDeque<Received>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl<P: Protocol + Spoken> Table<P> {
    pub(crate) fn new(clients: clients::Handle) -> Self {
        Self { clients, ringing: Mutex::default(), circuits: Mutex::default() }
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

    pub(crate) fn connect(
        &self,
        owner: Number,
        established: P::Established,
        up: Up,
    ) -> Result<Connected<P>, Refused> {
        let (circuit, number) = self.hold(&self.circuits, owner, up)?;
        Ok(Connected { circuit, number: number.0, established })
    }

    pub(crate) fn reap(&self, client: Number) {
        let mut circuits = locked(&self.circuits);
        let theirs: Vec<Number> = circuits.of(client).map(|(number, _)| number).collect();
        for number in theirs {
            let _ = circuits.take(number);
        }
    }
}
