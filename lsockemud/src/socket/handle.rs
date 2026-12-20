// SPDX-License-Identifier: ISC

use rax25_wire::{Call, Reply};
use rustix::process::Uid;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use super::{Ax25, Host, Socket, answer};
use crate::pair::{Cookie, End, Received};
use crate::{ax25, monitor};

const QUEUE: usize = 8;

#[derive(Clone)]
pub(crate) struct Handle {
    requests: mpsc::Sender<Asking>,
}

pub(crate) struct Asking {
    pub(crate) call: Call,
    pub(crate) uid: Uid,
    pub(crate) reply: oneshot::Sender<Reply>,
}

impl Handle {
    pub(crate) fn start(
        cookie: Cookie,
        socket: Socket,
        end: End,
        host: Host,
        running: &mut JoinSet<Cookie>,
    ) -> Self {
        let (requests, asking) = mpsc::channel(QUEUE);
        running.spawn(run(cookie, socket, end, host, asking));
        Self { requests }
    }

    pub(crate) async fn ask(&self, call: Call, uid: Uid) -> Option<Reply> {
        let (reply, replied) = oneshot::channel();
        self.requests.send(Asking { call, uid, reply }).await.ok()?;
        replied.await.ok()
    }
}

async fn run(
    cookie: Cookie,
    socket: Socket,
    end: End,
    host: Host,
    asking: mpsc::Receiver<Asking>,
) -> Cookie {
    tracing::debug!("socket {cookie}: made, {socket:?}");
    match socket {
        Socket::Ax25(Ax25::Seqpacket(state)) => {
            ax25::Socket::new(cookie, state, end, host).run(asking).await;
        }
        Socket::Packet(state) => monitor::Socket::new(cookie, state, end, host).run(asking).await,
        Socket::Ax25(Ax25::Dgram { .. } | Ax25::Raw { .. }) | Socket::Netrom | Socket::Rose => {
            unsupported(cookie, end, asking).await;
        }
    }
    tracing::debug!("socket {cookie}: closed");
    cookie
}

async fn unsupported(cookie: Cookie, mut end: End, mut asking: mpsc::Receiver<Asking>) {
    loop {
        tokio::select! {
            Some(Asking { call, reply, .. }) = asking.recv() => {
                let _ = reply.send(answer(&call));
            }
            received = end.incoming.receive() => match received {
                Ok(Received::Message(_)) => {}
                Ok(Received::Closed) => break,
                Err(why) => {
                    tracing::warn!("socket {cookie}: {why}");
                    break;
                }
            },
        }
    }
}
