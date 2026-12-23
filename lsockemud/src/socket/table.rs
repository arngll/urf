// SPDX-License-Identifier: ISC

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use rax25_wire::{Family, Kind, Reply};
use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use super::{Accepted, ControlReply, Handle, Host, Socket};
use crate::linux::ax25::Control;
use crate::linux::proc::NeighborNumbers;
use crate::pair::{Cookie, Pair};

const QUEUE: usize = 32;

#[derive(Clone)]
pub(crate) struct Table {
    commands: mpsc::Sender<Command>,
    live: watch::Receiver<HashSet<Cookie>>,
}

enum Command {
    Open { socket: Box<Socket>, reply: oneshot::Sender<io::Result<OwnedFd>> },
    Find { cookie: Cookie, reply: oneshot::Sender<Option<Handle>> },
    Accept { accepted: Box<Accepted>, reply: oneshot::Sender<io::Result<OwnedFd>> },
    Newest { family: Family, reply: oneshot::Sender<Vec<Handle>> },
}

impl Table {
    pub(crate) fn start(host: Host) -> Self {
        let (commands, received) = mpsc::channel(QUEUE);
        let (cookies, live) = watch::channel(HashSet::new());
        tokio::spawn(Live::new(host, cookies, commands.downgrade()).run(received));
        Self { commands, live }
    }

    pub(crate) async fn open(&self, socket: Socket) -> io::Result<OwnedFd> {
        let (reply, replied) = oneshot::channel();
        self.commands
            .send(Command::Open { socket: Box::new(socket), reply })
            .await
            .map_err(|_| stopped())?;
        replied.await.map_err(|_| stopped())?
    }

    pub(crate) async fn accept(&self, accepted: Accepted) -> io::Result<OwnedFd> {
        let (reply, replied) = oneshot::channel();
        let accept = Command::Accept { accepted: Box::new(accepted), reply };
        self.commands.send(accept).await.map_err(|_| stopped())?;
        replied.await.map_err(|_| stopped())?
    }

    pub(crate) async fn find(&self, cookie: Cookie) -> Option<Handle> {
        let (reply, replied) = oneshot::channel();
        self.commands.send(Command::Find { cookie, reply }).await.ok()?;
        replied.await.ok()?
    }

    pub(crate) async fn lines(
        &self,
        family: Family,
        neighbors: Arc<NeighborNumbers>,
    ) -> Vec<String> {
        let mut lines = Vec::new();
        for handle in self.newest(family).await {
            lines.extend(handle.line(Arc::clone(&neighbors)).await);
        }
        lines
    }

    pub(crate) fn control(&self, control: Control, reply: oneshot::Sender<Reply>) {
        let table = self.clone();
        tokio::spawn(async move {
            let _ = reply.send(table.controlled(control).await);
        });
    }

    async fn controlled(&self, control: Control) -> Reply {
        for handle in self.newest(Family::Ax25).await {
            if let ControlReply::Answered(reply) = handle.control(control.clone()).await {
                return reply;
            }
        }
        Reply::failed(Errno::NOTCONN)
    }

    async fn newest(&self, family: Family) -> Vec<Handle> {
        let (reply, replied) = oneshot::channel();
        let Ok(()) = self.commands.send(Command::Newest { family, reply }).await else {
            return Vec::new();
        };
        replied.await.unwrap_or_default()
    }

    pub(crate) fn live(&self) -> watch::Receiver<HashSet<Cookie>> {
        self.live.clone()
    }
}

struct Live {
    host: Host,
    sockets: HashMap<Cookie, Entry>,
    made: u64,
    running: JoinSet<Cookie>,
    cookies: watch::Sender<HashSet<Cookie>>,
    commands: mpsc::WeakSender<Command>,
}

struct Entry {
    handle: Handle,
    made: u64,
}

impl Live {
    fn new(
        host: Host,
        cookies: watch::Sender<HashSet<Cookie>>,
        commands: mpsc::WeakSender<Command>,
    ) -> Self {
        Self { host, sockets: HashMap::new(), made: 0, running: JoinSet::new(), cookies, commands }
    }

    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        loop {
            tokio::select! {
                Some(Ok(cookie)) = self.running.join_next() => self.closed(cookie),
                command = commands.recv() => match command {
                    Some(command) => self.carry_out(command),
                    None => break,
                },
            }
        }
    }

    fn carry_out(&mut self, command: Command) {
        match command {
            Command::Open { socket, reply } => {
                let _ = reply.send(self.open(*socket));
            }
            Command::Find { cookie, reply } => {
                let _ = reply.send(self.sockets.get(&cookie).map(|entry| entry.handle.clone()));
            }
            Command::Accept { accepted, reply } => {
                let _ = reply.send(self.accept(*accepted));
            }
            Command::Newest { family, reply } => {
                let _ = reply.send(self.newest(family));
            }
        }
    }

    fn newest(&self, family: Family) -> Vec<Handle> {
        let mut entries: Vec<&Entry> =
            self.sockets.values().filter(|entry| entry.handle.family() == family).collect();
        entries.sort_by_key(|entry| Reverse(entry.made));
        entries.into_iter().map(|entry| entry.handle.clone()).collect()
    }

    fn open(&mut self, socket: Socket) -> io::Result<OwnedFd> {
        let Pair { cookie, inode, ours, program } = Pair::new(socket.family(), socket.kind())?;
        let host = self.host.clone();
        let table = self.table()?;
        let handle = Handle::start(cookie, inode, socket, ours, host, table, &mut self.running);
        self.insert(cookie, handle);
        Ok(program)
    }

    fn accept(&mut self, accepted: Accepted) -> io::Result<OwnedFd> {
        let Pair { cookie, inode, ours, program } = Pair::new(accepted.family(), Kind::Seqpacket)?;
        let host = self.host.clone();
        let table = self.table()?;
        let handle =
            Handle::accepted(cookie, inode, accepted, ours, host, table, &mut self.running);
        self.insert(cookie, handle);
        Ok(program)
    }

    fn table(&self) -> io::Result<Table> {
        let commands = self.commands.upgrade().ok_or_else(stopped)?;
        Ok(Table { commands, live: self.cookies.subscribe() })
    }

    fn insert(&mut self, cookie: Cookie, handle: Handle) {
        self.made += 1;
        self.sockets.insert(cookie, Entry { handle, made: self.made });
        self.cookies.send_modify(|cookies| {
            cookies.insert(cookie);
        });
    }

    fn closed(&mut self, cookie: Cookie) {
        self.sockets.remove(&cookie);
        self.cookies.send_modify(|cookies| {
            cookies.remove(&cookie);
        });
    }
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the table of sockets has stopped")
}
