// SPDX-License-Identifier: ISC

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use urf::packet::{self, Arrival, Calls, Rung};

use super::{Listener, Listeners, Order, Placed, Protocol, Receiver, Receivers, Register};

type Offers<P> = mpsc::WeakUnboundedSender<super::Command<P>>;

pub(super) struct Handle<P: Protocol> {
    name: P::Key,
    commands: mpsc::UnboundedSender<Command<P>>,
    task: JoinHandle<()>,
}

enum Command<P: Protocol> {
    Dial { dial: P::Dial, reply: oneshot::Sender<Placed<P>> },
    Register { order: Order, register: Register<P>, registered: oneshot::Sender<()> },
    Offer(Rung<P>),
}

struct Arrivals<P: Protocol> {
    name: P::Key,
    offers: Offers<P>,
    listeners: Listeners<Listener<P>>,
    receivers: Receivers<Receiver<P>>,
}

impl<P: Protocol> Handle<P> {
    pub(super) fn start(name: P::Key, endpoint: packet::Endpoint<P>, offers: Offers<P>) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let arrivals = Arrivals {
            name: name.clone(),
            offers,
            listeners: Listeners::default(),
            receivers: Receivers::default(),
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

    pub(super) fn offer(&self, rung: Rung<P>) {
        let _ = self.commands.send(Command::Offer(rung));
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
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => arrivals.obey(command, &endpoint).await,
                None => break,
            },
            Some(arrival) = endpoint.next() => arrivals.arrived(arrival).await,
        }
    }
    endpoint.close().await;
}

impl<P: Protocol> Arrivals<P> {
    async fn obey(&mut self, command: Command<P>, endpoint: &packet::Endpoint<P>) {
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
            Command::Offer(rung) => self.ring_listeners(rung).await,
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

    async fn arrived(&mut self, arrival: Arrival<P>) {
        match arrival {
            Arrival::Ring(rung) => self.ring_listeners(rung).await,
            Arrival::Packet(packet) => self.deliver(&packet),
            Arrival::Dropped(_)
            | Arrival::PortChanged(_)
            | Arrival::Unanswered(_)
            | Arrival::Abandoned(..)
            | Arrival::Refused(_) => {}
        }
    }

    async fn ring_listeners(&mut self, rung: Rung<P>) {
        let Some(unheard) = pass_on(&mut self.listeners, rung) else { return };
        match P::fallback(&self.name).zip(self.offers.upgrade()) {
            Some((name, offers)) => {
                let _ = offers.send(super::Command::Offer { name, rung: unheard });
            }
            None => unheard.reject(None).await,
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

fn pass_on<P: Calls>(listeners: &mut Listeners<Listener<P>>, mut rung: Rung<P>) -> Option<Rung<P>> {
    while let Some((order, listener)) = listeners.newest() {
        match listener.ring(rung) {
            Ok(()) => return None,
            Err(unheard) => {
                listeners.forget(order);
                rung = *unheard;
            }
        }
    }
    Some(rung)
}
