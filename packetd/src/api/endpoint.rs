// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use urf::wire::Local;
use urf::wire::calls::{ListenEvent, Ring, Ringing};

use super::descriptor::Descriptor;
use super::outbox::{Opened, Outbox};
use super::rings::{self, Over, Rings, Waiting};
use super::{Number, clients};
use crate::acks::Timer;
use crate::listener::{Calls, Incoming};
use crate::switch;

enum Command<E> {
    Listen(Opened<E>),
    Close(Local),
}

pub(crate) struct Handle<E>(mpsc::UnboundedSender<Command<E>>);

impl<E> Handle<E> {
    pub(crate) fn listen(&self, opened: Opened<E>) {
        let _ = self.0.send(Command::Listen(opened));
    }

    pub(crate) fn close(&self, why: Local) {
        let _ = self.0.send(Command::Close(why));
    }
}

pub(crate) struct Setup {
    pub(crate) owner: Number,
    pub(crate) calls: Calls,
    pub(crate) backlog: NonZeroUsize,
    pub(crate) answer_time: Duration,
    pub(crate) timer: Arc<dyn Timer>,
    pub(crate) clients: clients::Handle,
    pub(crate) switch: switch::Handle,
}

pub(crate) fn answering<P: Rings>(setup: Setup) -> Handle<ListenEvent<P>>
where
    Ringing<P>: Descriptor,
{
    let (commands, mailbox) = mpsc::unbounded_channel();
    let task = Task::<P> {
        setup,
        outbox: Outbox::new(ListenEvent::Dropped),
        rings: JoinSet::new(),
        ringing: BTreeMap::new(),
        closing: None,
    };
    tokio::spawn(task.run(mailbox));
    Handle(commands)
}

struct Rung<P: Rings> {
    ring: Ring<P>,
    end: Option<oneshot::Sender<Local>>,
}

struct Task<P: Rings> {
    setup: Setup,
    outbox: Outbox<ListenEvent<P>>,
    rings: JoinSet<(Number, Over<P::Ended>)>,
    ringing: BTreeMap<Number, Rung<P>>,
    closing: Option<Local>,
}

impl<P: Rings> Task<P>
where
    Ringing<P>: Descriptor,
{
    async fn run(mut self, mut mailbox: mpsc::UnboundedReceiver<Command<ListenEvent<P>>>) {
        while self.closing.is_none() || !self.rings.is_empty() || !self.outbox.is_done() {
            let open = self.closing.is_none();
            tokio::select! {
                biased;
                command = mailbox.recv(), if open => match command {
                    Some(Command::Listen(opened)) => self.listen(opened),
                    Some(Command::Close(why)) => self.close(why),
                    None => self.close(Local::Stopping),
                },
                Some(Ok((number, over))) = self.rings.join_next() => self.over(number, over),
                Some(call) = self.setup.calls.take(), if open => self.arrived(call),
                () = self.outbox.send() => {}
            }
        }
    }

    fn listen(&mut self, opened: Opened<ListenEvent<P>>) {
        self.outbox.open(opened);
        for rung in self.ringing.values() {
            self.outbox.keep(ListenEvent::Ring(rung.ring.clone()));
        }
    }

    fn close(&mut self, why: Local) {
        self.closing = Some(why);
        self.setup.calls.close();
        for end in self.ringing.values_mut().filter_map(|rung| rung.end.take()) {
            let _ = end.send(why);
        }
    }

    fn arrived(&mut self, call: Incoming) {
        let switch = &self.setup.switch;
        let Some((caller, answer)) = P::caller(call, |port| switch.link_on(port)) else {
            return;
        };
        let discarded = P::rides_layer3(&caller).then(|| Arc::clone(switch.discarded()));
        let waiting = Waiting::new(answer, discarded);
        if self.ringing.len() >= self.setup.backlog.get() {
            return self.outbox.offer(ListenEvent::Refused(caller));
        }
        let Ok(names) = self.setup.clients.issue(self.setup.owner) else {
            return;
        };
        let ring = Ring { ringing: self.setup.clients.name(names), number: names.number.0, caller };
        let (end, ended) = oneshot::channel();
        let (timer, answer_time) = (Arc::clone(&self.setup.timer), self.setup.answer_time);
        self.rings.spawn(async move {
            (names.number, rings::ring::<P>(waiting, timer.elapse(answer_time), ended).await)
        });
        self.outbox.keep(ListenEvent::Ring(ring.clone()));
        self.ringing.insert(names.number, Rung { ring, end: Some(end) });
    }

    fn over(&mut self, number: Number, over: Over<P::Ended>) {
        let Some(Rung { ring, .. }) = self.ringing.remove(&number) else {
            return;
        };
        self.outbox.keep(match over {
            Over::Unanswered => ListenEvent::Unanswered(ring.ringing),
            Over::Abandoned(why) => ListenEvent::Abandoned(ring.ringing, why),
        });
    }
}

pub(crate) fn quiet<E: Send + 'static>(dropped: fn(u64) -> E) -> Handle<E> {
    let (commands, mut mailbox) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut outbox = Outbox::new(dropped);
        let mut open = true;
        while open || !outbox.is_done() {
            tokio::select! {
                command = mailbox.recv(), if open => match command {
                    Some(Command::Listen(opened)) => outbox.open(opened),
                    Some(Command::Close(_)) | None => open = false,
                },
                () = outbox.send() => {}
            }
        }
    });
    Handle(commands)
}
