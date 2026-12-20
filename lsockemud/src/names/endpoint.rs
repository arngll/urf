// SPDX-License-Identifier: ISC

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use urf::packet::{self, Arrival};
use urf::wire::ax25;
use urf::wire::calls::Ax25;

use super::Placed;

pub(super) struct Handle {
    commands: mpsc::UnboundedSender<Command>,
    task: JoinHandle<()>,
}

enum Command {
    Dial { dial: ax25::Dial, reply: oneshot::Sender<Placed> },
}

impl Handle {
    pub(super) fn start(endpoint: packet::Endpoint<Ax25>) -> Self {
        let (commands, received) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(endpoint, received));
        Self { commands, task }
    }

    pub(super) fn dial(&self, dial: ax25::Dial, reply: oneshot::Sender<Placed>) {
        let _ = self.commands.send(Command::Dial { dial, reply });
    }

    pub(super) async fn close(self) {
        let Self { commands, task } = self;
        drop(commands);
        if let Err(why) = task.await {
            tracing::warn!("an endpoint's task: {why}");
        }
    }
}

async fn run(mut endpoint: packet::Endpoint<Ax25>, mut commands: mpsc::UnboundedReceiver<Command>) {
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Dial { dial, reply }) => {
                    let dialing = endpoint.dial(dial);
                    tokio::spawn(async move {
                        let _ = reply.send(dialing.await);
                    });
                }
                None => break,
            },
            Some(arrival) = endpoint.next() => match arrival {
                Arrival::Ring(rung) => rung.reject(None).await,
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
