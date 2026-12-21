// SPDX-License-Identifier: ISC

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use urf::packet::{self, Arrival, Calls, Rung};

use super::{Listener, Listeners, Order, Placed};

pub(super) struct Handle<P: Calls> {
    commands: mpsc::UnboundedSender<Command<P>>,
    task: JoinHandle<()>,
}

enum Command<P: Calls> {
    Dial { dial: P::Dial, reply: oneshot::Sender<Placed<P>> },
    Listen { order: Order, listener: Listener<P>, listening: oneshot::Sender<()> },
}

impl<P: Calls> Handle<P> {
    pub(super) fn start(endpoint: packet::Endpoint<P>) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(endpoint, received));
        Self { commands, task }
    }

    pub(super) fn dial(&self, dial: P::Dial, reply: oneshot::Sender<Placed<P>>) {
        let _ = self.commands.send(Command::Dial { dial, reply });
    }

    pub(super) fn listen(
        &self,
        order: Order,
        listener: Listener<P>,
        listening: oneshot::Sender<()>,
    ) {
        let _ = self.commands.send(Command::Listen { order, listener, listening });
    }

    pub(super) async fn close(self) {
        let Self { commands, task } = self;
        drop(commands);
        if let Err(why) = task.await {
            tracing::warn!("an endpoint's task: {why}");
        }
    }
}

async fn run<P: Calls>(
    mut endpoint: packet::Endpoint<P>,
    mut commands: mpsc::UnboundedReceiver<Command<P>>,
) {
    let mut listeners = Listeners::default();
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Dial { dial, reply }) => {
                    let dialing = endpoint.dial(dial);
                    tokio::spawn(async move {
                        let _ = reply.send(dialing.await);
                    });
                }
                Some(Command::Listen { order, listener, listening }) => {
                    listeners.listen(order, listener);
                    let _ = listening.send(());
                }
                None => break,
            },
            Some(arrival) = endpoint.next() => match arrival {
                Arrival::Ring(rung) => {
                    if let Some(unheard) = pass_on(&mut listeners, rung) {
                        unheard.reject(None).await;
                    }
                }
                Arrival::Packet(_)
                | Arrival::Dropped(_)
                | Arrival::PortChanged(_)
                | Arrival::Unanswered(_)
                | Arrival::Abandoned(..)
                | Arrival::Refused(_) => {}
            },
        }
    }
    endpoint.close().await;
}

fn pass_on<P: Calls>(listeners: &mut Listeners<Listener<P>>, mut rung: Rung<P>) -> Option<Rung<P>> {
    while let Some((order, listener)) = listeners.taker() {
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
