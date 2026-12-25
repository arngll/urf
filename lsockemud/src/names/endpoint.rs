// SPDX-License-Identifier: ISC

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use urf::packet::calls::{Cause, Ringing};
use urf::packet::wire::Local;
use urf::packet::{self, Arrival, Calls, Rung};

use super::{Listener, Listeners, Order, Placed, Protocol, Receiver, Receivers, Register, Ring};

type Offers<P> = mpsc::WeakUnboundedSender<super::Command<P>>;

pub(super) struct Handle<P: Protocol> {
    name: P::Key,
    commands: mpsc::UnboundedSender<Command<P>>,
    task: JoinHandle<()>,
}

enum Command<P: Protocol> {
    Dial { dial: P::Dial, reply: oneshot::Sender<Placed<P>> },
    Register { order: Order, register: Register<P>, registered: oneshot::Sender<()> },
    Offer(Ring<P>),
}

struct Arrivals<P: Protocol> {
    name: P::Key,
    offers: Offers<P>,
    listeners: Listeners<Listener<P>>,
    receivers: Receivers<Receiver<P>>,
    calls: Vec<RingingCall<P>>,
}

struct RingingCall<P: Protocol> {
    ringing: Ringing<P>,
    ended: oneshot::Sender<Cause<P::Ended>>,
}

impl<P: Protocol> Handle<P> {
    pub(super) fn start(name: P::Key, endpoint: packet::Endpoint<P>, offers: Offers<P>) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let arrivals = Arrivals {
            name: name.clone(),
            offers,
            listeners: Listeners::default(),
            receivers: Receivers::default(),
            calls: Vec::new(),
        };
        let task = tokio::spawn(run(arrivals, endpoint, received));
        Self { name, commands, task }
    }

    pub(super) fn dial(&self, dial: P::Dial, reply: oneshot::Sender<Placed<P>>) {
        let _ = self.commands.send(Command::Dial { dial, reply });
    }

    pub(super) fn register(
        &self,
        order: Order,
        register: Register<P>,
        registered: oneshot::Sender<()>,
    ) {
        let _ = self.commands.send(Command::Register { order, register, registered });
    }

    pub(super) fn offer(&self, ring: Ring<P>) {
        let _ = self.commands.send(Command::Offer(ring));
    }

    pub(super) async fn close(self) {
        let Self { name, commands, task } = self;
        drop(commands);
        if let Err(why) = task.await {
            tracing::error!("{name}: the endpoint's task panicked: {why}");
        }
    }
}

async fn run<P: Protocol>(
    mut arrivals: Arrivals<P>,
    mut endpoint: packet::Endpoint<P>,
    mut commands: mpsc::UnboundedReceiver<Command<P>>,
) {
    let mut bound = endpoint.bound();
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => arrivals.carry_out(command, &endpoint).await,
                None => break,
            },
            Some(arrival) = endpoint.next() => arrivals.handle_arrival(arrival).await,
            Ok(()) = bound.changed() => {
                if !*bound.borrow() {
                    arrivals.calls.clear();
                }
            }
        }
    }
    endpoint.close().await;
}

impl<P: Protocol> Arrivals<P> {
    async fn carry_out(&mut self, command: Command<P>, endpoint: &packet::Endpoint<P>) {
        match command {
            Command::Dial { dial, reply } => {
                let dialing = endpoint.dial(dial);
                tokio::spawn(async move {
                    let _ = reply.send(dialing.await);
                });
            }
            Command::Register { order, register, registered } => {
                self.register(order, register);
                let _ = registered.send(());
            }
            Command::Offer(ring) => self.ring_listeners(ring).await,
        }
    }

    fn register(&mut self, order: Order, register: Register<P>) {
        match register {
            Register::Listener(listener) => self.listeners.insert(order, listener),
            Register::Receiver(receiver) => self.receivers.insert(order, receiver),
            Register::Filter(filter) => {
                if let Some(receiver) = self.receivers.get_mut(order) {
                    receiver.filter = filter;
                }
            }
        }
    }

    async fn handle_arrival(&mut self, arrival: Arrival<P>) {
        match arrival {
            Arrival::Ring(rung) => {
                let ring = self.ring(rung);
                self.ring_listeners(ring).await;
            }
            Arrival::Packet(packet) => self.deliver(&packet),
            Arrival::Unanswered(ringing) => {
                self.call_ended(&ringing, Cause::Local(Local::Unanswered));
            }
            Arrival::Abandoned(ringing, cause) => self.call_ended(&ringing, cause),
            Arrival::Dropped(_)
            | Arrival::PortChanged(_)
            | Arrival::Refused(_)
            | Arrival::Handed(_) => {}
        }
    }

    fn ring(&mut self, rung: Rung<P>) -> Ring<P> {
        self.calls.retain(|call| !call.ended.is_closed());
        let (ended, end) = oneshot::channel();
        self.calls.push(RingingCall { ringing: rung.ringing().clone(), ended });
        Ring { rung, ended: end }
    }

    fn call_ended(&mut self, ringing: &Ringing<P>, cause: Cause<P::Ended>) {
        if let Some(index) = self.calls.iter().position(|call| call.ringing == *ringing) {
            let _ = self.calls.swap_remove(index).ended.send(cause);
        }
    }

    async fn ring_listeners(&mut self, ring: Ring<P>) {
        let Some(unheard) = pass_on(&mut self.listeners, ring) else { return };
        match P::fallback(&self.name).zip(self.offers.upgrade()) {
            Some((name, offers)) => {
                let _ = offers.send(super::Command::Offer { name, ring: unheard });
            }
            None => unheard.rung.reject(None).await,
        }
    }

    fn deliver(&mut self, packet: &P::Packet) {
        self.receivers.retain(|receiver| !receiver.packets.is_closed());
        let takers = self.receivers.takers(|receiver| P::takes(&receiver.filter, packet));
        for order in takers {
            if let Some(receiver) = self.receivers.get(order) {
                let _ = receiver.packets.send(packet.clone());
            }
        }
    }
}

fn pass_on<P: Calls>(listeners: &mut Listeners<Listener<P>>, mut ring: Ring<P>) -> Option<Ring<P>> {
    while let Some((order, listener)) = listeners.newest() {
        match listener.ring(ring) {
            Ok(()) => return None,
            Err(unheard) => {
                listeners.forget(order);
                ring = *unheard;
            }
        }
    }
    Some(ring)
}
