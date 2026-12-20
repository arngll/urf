// SPDX-License-Identifier: ISC

use rax25_wire::{Name, Reply};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use super::{Asked, Socket, answer};
use crate::pair::{End, Received};

const QUEUE: usize = 8;

#[derive(Clone)]
pub(crate) struct Handle {
    requests: mpsc::Sender<Asking>,
}

struct Asking {
    asked: Asked,
    reply: oneshot::Sender<Reply<'static>>,
}

impl Handle {
    pub(crate) fn start(name: Name, socket: Socket, end: End, running: &mut JoinSet<Name>) -> Self {
        let (requests, asking) = mpsc::channel(QUEUE);
        running.spawn(run(name, socket, end, asking));
        Self { requests }
    }

    pub(crate) async fn ask(&self, asked: Asked) -> Option<Reply<'static>> {
        let (reply, replied) = oneshot::channel();
        self.requests.send(Asking { asked, reply }).await.ok()?;
        replied.await.ok()
    }
}

async fn run(name: Name, socket: Socket, end: End, mut asking: mpsc::Receiver<Asking>) -> Name {
    tracing::debug!("{name}: made, protocol {:?}", socket.protocol);
    loop {
        tokio::select! {
            Some(Asking { asked, reply }) = asking.recv() => {
                let _ = reply.send(answer(asked.request()));
            }
            received = end.receive() => match received {
                Ok(Received::Message(_)) => {}
                Ok(Received::Closed) => break,
                Err(why) => {
                    tracing::warn!("{name}: {why}");
                    break;
                }
            },
        }
    }
    tracing::debug!("{name}: closed");
    name
}
