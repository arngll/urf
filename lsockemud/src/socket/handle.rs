// SPDX-License-Identifier: ISC

use rax25_wire::{Call, Family, Reply};
use rustix::process::Uid;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use super::{Ax25, Host, Socket, State, Table, answer, ax25, netrom};
use crate::pair::{Cookie, End, Received};
use crate::{circuit, datagram, monitor};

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

pub(crate) enum Accepted {
    Ax25(circuit::Accepted<ax25::Seqpacket>),
    Netrom(circuit::Accepted<netrom::Seqpacket>),
}

impl Accepted {
    pub(crate) fn family(&self) -> Family {
        match self {
            Self::Ax25(_) => Family::Ax25,
            Self::Netrom(_) => Family::Netrom,
        }
    }
}

impl From<circuit::Accepted<ax25::Seqpacket>> for Accepted {
    fn from(accepted: circuit::Accepted<ax25::Seqpacket>) -> Self {
        Self::Ax25(accepted)
    }
}

impl From<circuit::Accepted<netrom::Seqpacket>> for Accepted {
    fn from(accepted: circuit::Accepted<netrom::Seqpacket>) -> Self {
        Self::Netrom(accepted)
    }
}

impl Handle {
    pub(crate) fn start(
        cookie: Cookie,
        socket: Socket,
        end: End,
        host: Host,
        table: Table,
        running: &mut JoinSet<Cookie>,
    ) -> Self {
        let (requests, asking) = mpsc::channel(QUEUE);
        running.spawn(run(cookie, socket, end, host, table, asking));
        Self { requests }
    }

    pub(crate) fn accepted(
        cookie: Cookie,
        accepted: Accepted,
        end: End,
        host: Host,
        table: Table,
        running: &mut JoinSet<Cookie>,
    ) -> Self {
        let (requests, asking) = mpsc::channel(QUEUE);
        match accepted {
            Accepted::Ax25(accepted) => {
                let names = host.names.clone();
                let socket = circuit::Socket::accepted(cookie, accepted, names, end, host, table);
                running.spawn(answered(cookie, socket, asking));
            }
            Accepted::Netrom(accepted) => {
                let names = host.netrom.clone();
                let socket = circuit::Socket::accepted(cookie, accepted, names, end, host, table);
                running.spawn(answered(cookie, socket, asking));
            }
        }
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
    table: Table,
    asking: mpsc::Receiver<Asking>,
) -> Cookie {
    tracing::debug!("socket {cookie}: made, {socket:?}");
    match socket {
        Socket::Ax25(Ax25::Seqpacket(state)) => {
            let names = host.names.clone();
            circuit::Socket::new(cookie, state, names, end, host, table).run(asking).await;
        }
        Socket::Ax25(Ax25::Datagram(state)) => {
            let names = host.names.clone();
            datagram::Socket::new(cookie, state, names, end, host).run(asking).await;
        }
        Socket::Netrom(state) => {
            let names = host.netrom.clone();
            circuit::Socket::new(cookie, state, names, end, host, table).run(asking).await;
        }
        Socket::Packet(state) => monitor::Socket::new(cookie, state, end, host).run(asking).await,
        Socket::Rose => {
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

async fn answered<S: State>(
    cookie: Cookie,
    socket: circuit::Socket<S>,
    asking: mpsc::Receiver<Asking>,
) -> Cookie
where
    Accepted: From<circuit::Accepted<S>>,
{
    tracing::debug!("socket {cookie}: made for a call that arrived");
    socket.run(asking).await;
    tracing::debug!("socket {cookie}: closed");
    cookie
}
