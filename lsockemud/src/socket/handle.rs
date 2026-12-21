// SPDX-License-Identifier: ISC

use std::sync::Arc;

use rax25_wire::{Call, Family, Monotonic, Reply};
use rustix::process::Uid;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use super::{Ax25, Host, Seqpacket, Socket, Table, ax25, netrom, rose};
use crate::linux::ax25::Control;
use crate::linux::proc::NeighborNumbers;
use crate::pair::{Cookie, End};
use crate::{circuit, datagram, monitor};

const QUEUE: usize = 8;

#[derive(Clone)]
pub(crate) struct Handle {
    requests: mpsc::Sender<Command>,
    family: Family,
}

pub(crate) enum Command {
    Call(Asking),
    EmptyRead { peeked: bool, entered: Monotonic, reply: oneshot::Sender<Reply> },
    Line { neighbors: Arc<NeighborNumbers>, reply: oneshot::Sender<Option<String>> },
    Control { control: Control, reply: oneshot::Sender<ControlReply> },
}

pub(crate) enum ControlReply {
    Answered(Reply),
    NotThisCircuit,
}

pub(crate) struct Asking {
    pub(crate) call: Call,
    pub(crate) uid: Uid,
    pub(crate) reply: oneshot::Sender<Reply>,
}

pub(crate) enum Accepted {
    Ax25(circuit::Accepted<ax25::Seqpacket>),
    Netrom(circuit::Accepted<netrom::Seqpacket>),
    Rose(circuit::Accepted<rose::Seqpacket>),
}

impl Accepted {
    pub(crate) fn family(&self) -> Family {
        match self {
            Self::Ax25(_) => Family::Ax25,
            Self::Netrom(_) => Family::Netrom,
            Self::Rose(_) => Family::Rose,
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

impl From<circuit::Accepted<rose::Seqpacket>> for Accepted {
    fn from(accepted: circuit::Accepted<rose::Seqpacket>) -> Self {
        Self::Rose(accepted)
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
        let family = socket.family();
        let (requests, commands) = mpsc::channel(QUEUE);
        running.spawn(run(cookie, socket, end, host, table, commands));
        Self { requests, family }
    }

    pub(crate) fn accepted(
        cookie: Cookie,
        accepted: Accepted,
        end: End,
        host: Host,
        table: Table,
        running: &mut JoinSet<Cookie>,
    ) -> Self {
        let family = accepted.family();
        let (requests, commands) = mpsc::channel(QUEUE);
        match accepted {
            Accepted::Ax25(accepted) => {
                let names = host.names.clone();
                let socket = circuit::Socket::accepted(cookie, accepted, names, end, host, table);
                running.spawn(answered(cookie, socket, commands));
            }
            Accepted::Netrom(accepted) => {
                let names = host.netrom.clone();
                let socket = circuit::Socket::accepted(cookie, accepted, names, end, host, table);
                running.spawn(answered(cookie, socket, commands));
            }
            Accepted::Rose(accepted) => {
                let names = host.rose.clone();
                let socket = circuit::Socket::accepted(cookie, accepted, names, end, host, table);
                running.spawn(answered(cookie, socket, commands));
            }
        }
        Self { requests, family }
    }

    pub(crate) async fn ask(&self, call: Call, uid: Uid) -> Option<Reply> {
        let (reply, replied) = oneshot::channel();
        self.requests.send(Command::Call(Asking { call, uid, reply })).await.ok()?;
        replied.await.ok()
    }

    pub(crate) async fn empty_read(&self, peeked: bool, entered: Monotonic) -> Option<Reply> {
        let (reply, replied) = oneshot::channel();
        self.requests.send(Command::EmptyRead { peeked, entered, reply }).await.ok()?;
        replied.await.ok()
    }

    pub(crate) async fn line(&self, neighbors: Arc<NeighborNumbers>) -> Option<String> {
        let (reply, replied) = oneshot::channel();
        self.requests.send(Command::Line { neighbors, reply }).await.ok()?;
        replied.await.ok()?
    }

    pub(crate) async fn control(&self, control: Control) -> ControlReply {
        let (reply, replied) = oneshot::channel();
        let asked = self.requests.send(Command::Control { control, reply }).await;
        match asked {
            Ok(()) => replied.await.unwrap_or(ControlReply::NotThisCircuit),
            Err(_) => ControlReply::NotThisCircuit,
        }
    }

    pub(crate) fn family(&self) -> Family {
        self.family
    }
}

async fn run(
    cookie: Cookie,
    socket: Socket,
    end: End,
    host: Host,
    table: Table,
    commands: mpsc::Receiver<Command>,
) -> Cookie {
    tracing::debug!("socket {cookie}: made, {socket:?}");
    match socket {
        Socket::Ax25(Ax25::Seqpacket(state)) => {
            let names = host.names.clone();
            circuit::Socket::new(cookie, state, names, end, host, table).run(commands).await;
        }
        Socket::Ax25(Ax25::Datagram(state)) => {
            let names = host.names.clone();
            datagram::Socket::new(cookie, state, names, end, host, table).run(commands).await;
        }
        Socket::Netrom(state) => {
            let names = host.netrom.clone();
            circuit::Socket::new(cookie, state, names, end, host, table).run(commands).await;
        }
        Socket::Rose(state) => {
            let names = host.rose.clone();
            circuit::Socket::new(cookie, state, names, end, host, table).run(commands).await;
        }
        Socket::Packet(state) => monitor::Socket::new(cookie, state, end, host).run(commands).await,
    }
    tracing::debug!("socket {cookie}: closed");
    cookie
}

async fn answered<S: Seqpacket>(
    cookie: Cookie,
    socket: circuit::Socket<S>,
    commands: mpsc::Receiver<Command>,
) -> Cookie
where
    Accepted: From<circuit::Accepted<S>>,
{
    tracing::debug!("socket {cookie}: made for a call that arrived");
    socket.run(commands).await;
    tracing::debug!("socket {cookie}: closed");
    cookie
}
