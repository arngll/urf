// SPDX-License-Identifier: ISC

use rax25_wire::Reply;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use super::{Call, Socket, answer};
use crate::pair::{Cookie, End, Received};

const QUEUE: usize = 8;

#[derive(Clone)]
pub(crate) struct Handle {
    requests: mpsc::Sender<Asking>,
}

struct Asking {
    call: Call,
    reply: oneshot::Sender<Reply<'static>>,
}

impl Handle {
    pub(crate) fn start(
        cookie: Cookie,
        socket: Socket,
        end: End,
        running: &mut JoinSet<Cookie>,
    ) -> Self {
        let (requests, asking) = mpsc::channel(QUEUE);
        running.spawn(run(cookie, socket, end, asking));
        Self { requests }
    }

    pub(crate) async fn ask(&self, call: Call) -> Option<Reply<'static>> {
        let (reply, replied) = oneshot::channel();
        self.requests.send(Asking { call, reply }).await.ok()?;
        replied.await.ok()
    }
}

async fn run(
    cookie: Cookie,
    socket: Socket,
    end: End,
    mut asking: mpsc::Receiver<Asking>,
) -> Cookie {
    tracing::debug!("socket {cookie}: made, {socket:?}");
    loop {
        tokio::select! {
            Some(Asking { call, reply }) = asking.recv() => {
                let _ = reply.send(answer(&call));
            }
            received = end.receive() => match received {
                Ok(Received::Message(_)) => {}
                Ok(Received::Closed) => break,
                Err(why) => {
                    tracing::warn!("socket {cookie}: {why}");
                    break;
                }
            },
        }
    }
    tracing::debug!("socket {cookie}: closed");
    cookie
}
