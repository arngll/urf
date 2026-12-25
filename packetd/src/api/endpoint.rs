// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use urf::ax25;
use urf::packet::calls::{ListenEvent, Ring, Ringing};
use urf::packet::link::Port;
use urf::packet::wire::Local;

use super::Number;
use super::calls::Table;
use super::descriptor::Names;
use super::outbox::Outbox;
use super::ringing::{self, Call, Over, Rang, Waiting};
use super::rings::Rings;
use crate::acks::Timer;
use crate::listener::{Arrival, Arrivals, Incoming, Told};
use crate::switch;

#[derive(Default)]
pub(crate) struct Handle(Option<oneshot::Sender<Local>>);

impl Handle {
    pub(crate) fn close(self, why: Local) {
        let _ = self.0.map(|close| close.send(why));
    }
}

pub(crate) struct Setup<P: Rings> {
    pub(crate) names: Names,
    pub(crate) name: P::Name,
    pub(crate) arrivals: Arrivals,
    pub(crate) events: mpsc::Sender<ListenEvent<P>>,
    pub(crate) backlog: usize,
    pub(crate) answer_time: Duration,
    pub(crate) timer: Arc<dyn Timer>,
    pub(crate) table: Arc<Table<P>>,
    pub(crate) switch: switch::Handle,
}

pub(crate) fn answering<P: Rings>(setup: Setup<P>) -> Handle {
    let (close, closed) = oneshot::channel();
    let task = Task::<P> {
        outbox: Outbox::new(setup.events.clone(), ListenEvent::Dropped),
        setup,
        rings: JoinSet::new(),
        ringing: BTreeMap::new(),
        closing: None,
    };
    tokio::spawn(task.run(closed));
    Handle(Some(close))
}

struct Rung<P: Rings> {
    ringing: Ringing<P>,
    end: Option<oneshot::Sender<Local>>,
}

struct Task<P: Rings> {
    setup: Setup<P>,
    outbox: Outbox<ListenEvent<P>>,
    rings: JoinSet<(Number, Over<P>)>,
    ringing: BTreeMap<Number, Rung<P>>,
    closing: Option<Local>,
}

impl<P: Rings> Task<P> {
    async fn run(mut self, mut closed: oneshot::Receiver<Local>) {
        while self.closing.is_none() || !self.rings.is_empty() || !self.outbox.is_done() {
            let open = self.closing.is_none();
            tokio::select! {
                biased;
                why = &mut closed, if open => self.close(why.unwrap_or(Local::Stopping)),
                Some(Ok((number, over))) = self.rings.join_next() => self.over(number, over),
                Some(told) = self.setup.arrivals.take(), if open => match told {
                    Told::Arrived(Arrival::Call(call)) => self.arrived(call),
                    Told::Arrived(Arrival::Packet(packet)) => self.heard(packet),
                    Told::Arrived(Arrival::Datagram(datagram)) => {
                        if let Some(packet) = P::datagram(datagram) {
                            self.outbox.offer(ListenEvent::Received(packet));
                        }
                    }
                    Told::PortChanged(port) => self.outbox.keep(ListenEvent::PortChanged(port)),
                },
                () = self.outbox.send() => {}
            }
        }
    }

    fn close(&mut self, why: Local) {
        self.closing = Some(why);
        self.setup.arrivals.close();
        for end in self.ringing.values_mut().filter_map(|rung| rung.end.take()) {
            let _ = end.send(why);
        }
    }

    fn heard(&mut self, packet: ax25::wire::Received) {
        if let Some(packet) = P::packet(packet) {
            self.outbox.offer(ListenEvent::Received(packet));
        }
    }

    fn arrived(&mut self, call: Incoming) {
        let switch = &self.setup.switch;
        let Some((caller, answer)) = P::caller(call, |beneath| switch.link_on(beneath)) else {
            return;
        };
        let discarded = P::rides_layer3(&caller).then(|| Arc::clone(switch.discarded()));
        let waiting = Waiting::new(answer, discarded);
        if self.ringing.len() >= self.setup.backlog {
            return self.outbox.offer(ListenEvent::Refused(caller));
        }
        let (Names { number, owner }, table) = (self.setup.names, Arc::clone(&self.setup.table));
        let (name, since) = (self.setup.name.clone(), Timestamp::now());
        let rang = Arc::new(Rang { client: owner, name, caller: caller.clone(), since });
        let (handle, mailbox) = ringing::mailbox(Arc::clone(&rang), Some(number));
        let Ok((ringing, number)) = table.ring(owner, handle) else {
            return;
        };
        let ring = Ring { ringing, number: number.0, caller };
        let names = Names { number, owner };
        let (calls, switch) = (Arc::clone(&table), switch.clone());
        let call = Call { names, rang, waiting, mailbox, table: calls, switch };
        let (end, ended) = oneshot::channel::<Local>();
        let answer_time = self.setup.timer.elapse(self.setup.answer_time);
        self.rings.spawn(async move {
            let ended = async { ended.await.unwrap_or(Local::Stopping) };
            let over = call.ring(answer_time, ended).await;
            table.forget_ringing(number);
            (number, over)
        });
        self.ringing.insert(number, Rung { ringing: ring.ringing.clone(), end: Some(end) });
        self.outbox.keep(ListenEvent::Ring(ring));
    }

    fn over(&mut self, number: Number, over: Over<P>) {
        if let Some(Rung { ringing, .. }) = self.ringing.remove(&number)
            && let Some(event) = over.told(&self.setup.table, ringing)
        {
            self.outbox.keep(event);
        }
    }
}

pub(crate) fn hearing<T: Send + 'static, E: Send + 'static>(
    packets: Arrivals<T>,
    received: fn(T) -> E,
    changed: fn(Port) -> E,
    dropped: fn(u64) -> E,
    events: mpsc::Sender<E>,
) -> Handle {
    let (close, mut closed) = oneshot::channel();
    tokio::spawn(async move {
        let mut outbox = Outbox::new(events, dropped);
        let mut open = true;
        while open || !outbox.is_done() {
            tokio::select! {
                biased;
                _ = &mut closed, if open => open = false,
                Some(told) = packets.take(), if open => match told {
                    Told::Arrived(packet) => outbox.offer(received(packet)),
                    Told::PortChanged(port) => outbox.keep(changed(port)),
                },
                () = outbox.send() => {}
            }
        }
    });
    Handle(Some(close))
}

#[cfg(test)]
mod tests;
