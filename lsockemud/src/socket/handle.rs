// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;
use std::sync::Arc;

use rax25_wire::{Call, Family, Kind, Monotonic, Reply};
use rustix::io::Errno;
use rustix::process::Uid;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use super::{Ax25, Connection, Host, Socket, Table, ax25, kind_with, netrom, rose};
use crate::linux::ax25::Control;
use crate::linux::proc::NeighborNumbers;
use crate::pair::{Cookie, End, Inode};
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
    GiveBack { caller: Vec<u8>, call: OwnedFd, reply: oneshot::Sender<Reply> },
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
    pub(crate) interrupted: mpsc::Receiver<()>,
}

pub(crate) struct Asked {
    replied: oneshot::Receiver<Reply>,
    interrupt: mpsc::Sender<()>,
}

pub(crate) enum Accepted {
    Ax25(circuit::Accepted<ax25::Connection>),
    Netrom(circuit::Accepted<netrom::Connection>),
    Rose(circuit::Accepted<rose::Connection>),
}

impl Accepted {
    pub(crate) fn family(&self) -> Family {
        match self {
            Self::Ax25(_) => Family::Ax25,
            Self::Netrom(_) => Family::Netrom,
            Self::Rose(_) => Family::Rose,
        }
    }

    pub(crate) fn kind(&self) -> Kind {
        kind_with(match self {
            Self::Ax25(accepted) => accepted.state.circuit(),
            Self::Netrom(accepted) => accepted.state.circuit(),
            Self::Rose(accepted) => accepted.state.circuit(),
        })
    }
}

impl From<circuit::Accepted<ax25::Connection>> for Accepted {
    fn from(accepted: circuit::Accepted<ax25::Connection>) -> Self {
        Self::Ax25(accepted)
    }
}

impl From<circuit::Accepted<netrom::Connection>> for Accepted {
    fn from(accepted: circuit::Accepted<netrom::Connection>) -> Self {
        Self::Netrom(accepted)
    }
}

impl From<circuit::Accepted<rose::Connection>> for Accepted {
    fn from(accepted: circuit::Accepted<rose::Connection>) -> Self {
        Self::Rose(accepted)
    }
}

impl Asked {
    pub(crate) async fn reply(&mut self) -> Reply {
        (&mut self.replied).await.unwrap_or_else(|_| Reply::failed(Errno::NOTCONN))
    }

    pub(crate) fn interrupt(&self) {
        let _ = self.interrupt.try_send(());
    }
}

impl Handle {
    pub(crate) fn start(
        cookie: Cookie,
        inode: Inode,
        socket: Socket,
        end: End,
        host: Host,
        table: Table,
        running: &mut JoinSet<Cookie>,
    ) -> Self {
        let family = socket.family();
        let (requests, commands) = mpsc::channel(QUEUE);
        running.spawn(run(cookie, inode, socket, end, host, table, commands));
        Self { requests, family }
    }

    pub(crate) fn accepted(
        cookie: Cookie,
        inode: Inode,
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
                let socket = circuit::Socket::accepted(cookie, inode, accepted, end, host, table);
                running.spawn(run_accepted(cookie, socket, commands));
            }
            Accepted::Netrom(accepted) => {
                let socket = circuit::Socket::accepted(cookie, inode, accepted, end, host, table);
                running.spawn(run_accepted(cookie, socket, commands));
            }
            Accepted::Rose(accepted) => {
                let socket = circuit::Socket::accepted(cookie, inode, accepted, end, host, table);
                running.spawn(run_accepted(cookie, socket, commands));
            }
        }
        Self { requests, family }
    }

    pub(crate) async fn ask(&self, call: Call, uid: Uid) -> Asked {
        let (reply, replied) = oneshot::channel();
        let (interrupt, interrupted) = mpsc::channel(1);
        let _ = self.requests.send(Command::Call(Asking { call, uid, reply, interrupted })).await;
        Asked { replied, interrupt }
    }

    pub(crate) async fn empty_read(&self, peeked: bool, entered: Monotonic) -> Option<Reply> {
        let (reply, replied) = oneshot::channel();
        self.requests.send(Command::EmptyRead { peeked, entered, reply }).await.ok()?;
        replied.await.ok()
    }

    pub(crate) async fn peer(&self, uid: Uid) -> Result<Vec<u8>, Errno> {
        match self.ask(Call::GetPeerName, uid).await.reply().await {
            Reply::Done { data, .. } => Ok(data),
            Reply::Failed { errno } => Err(Errno::from_raw_os_error(errno)),
            Reply::Fill => Err(Errno::PROTO),
        }
    }

    pub(crate) async fn give_back(&self, caller: Vec<u8>, call: OwnedFd) -> Reply {
        let (reply, replied) = oneshot::channel();
        let given = self.requests.send(Command::GiveBack { caller, call, reply }).await;
        let Ok(()) = given else { return Reply::failed(Errno::NOTCONN) };
        replied.await.unwrap_or_else(|_| Reply::failed(Errno::NOTCONN))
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
    inode: Inode,
    socket: Socket,
    end: End,
    host: Host,
    table: Table,
    commands: mpsc::Receiver<Command>,
) -> Cookie {
    tracing::debug!("socket {cookie}: made, {socket:?}");
    match socket {
        Socket::Ax25(Ax25::Connection(state)) => {
            circuit::Socket::new(cookie, inode, state, end, host, table).run(commands).await;
        }
        Socket::Ax25(Ax25::Datagram(state)) => {
            datagram::Socket::new(cookie, inode, state, end, host, table).run(commands).await;
        }
        Socket::Netrom(state) => {
            circuit::Socket::new(cookie, inode, state, end, host, table).run(commands).await;
        }
        Socket::Rose(state) => {
            circuit::Socket::new(cookie, inode, state, end, host, table).run(commands).await;
        }
        Socket::Packet(state) => monitor::Socket::new(cookie, state, end, host).run(commands).await,
    }
    tracing::debug!("socket {cookie}: closed");
    cookie
}

async fn run_accepted<S: Connection>(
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
