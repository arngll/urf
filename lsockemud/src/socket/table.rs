// SPDX-License-Identifier: ISC

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::OwnedFd;

use rax25_wire::Name;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use super::{Handle, Socket};
use crate::pair::Pair;

const QUEUE: usize = 32;

#[derive(Clone)]
pub(crate) struct Table {
    commands: mpsc::Sender<Command>,
    live: watch::Receiver<HashSet<Name>>,
}

enum Command {
    Open { socket: Socket, reply: oneshot::Sender<io::Result<OwnedFd>> },
    Find { name: Name, reply: oneshot::Sender<Option<Handle>> },
}

impl Table {
    pub(crate) fn start() -> Self {
        let (commands, received) = mpsc::channel(QUEUE);
        let (names, live) = watch::channel(HashSet::new());
        tokio::spawn(Live::new(names).run(received));
        Self { commands, live }
    }

    pub(crate) async fn open(&self, socket: Socket) -> io::Result<OwnedFd> {
        let (reply, replied) = oneshot::channel();
        let stopped =
            || io::Error::new(io::ErrorKind::BrokenPipe, "the table of sockets has stopped");
        self.commands.send(Command::Open { socket, reply }).await.map_err(|_| stopped())?;
        replied.await.map_err(|_| stopped())?
    }

    pub(crate) async fn find(&self, name: Name) -> Option<Handle> {
        let (reply, replied) = oneshot::channel();
        self.commands.send(Command::Find { name, reply }).await.ok()?;
        replied.await.ok()?
    }

    pub(crate) fn live(&self) -> watch::Receiver<HashSet<Name>> {
        self.live.clone()
    }
}

struct Live {
    next: u64,
    sockets: HashMap<Name, Handle>,
    running: JoinSet<Name>,
    names: watch::Sender<HashSet<Name>>,
}

impl Live {
    fn new(names: watch::Sender<HashSet<Name>>) -> Self {
        Self { next: 1, sockets: HashMap::new(), running: JoinSet::new(), names }
    }

    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        loop {
            tokio::select! {
                Some(Ok(name)) = self.running.join_next() => self.closed(name),
                command = commands.recv() => match command {
                    Some(command) => self.obey(command),
                    None => break,
                },
            }
        }
    }

    fn obey(&mut self, command: Command) {
        match command {
            Command::Open { socket, reply } => {
                let _ = reply.send(self.open(socket));
            }
            Command::Find { name, reply } => {
                let _ = reply.send(self.sockets.get(&name).cloned());
            }
        }
    }

    fn open(&mut self, socket: Socket) -> io::Result<OwnedFd> {
        let Pair { name, ours, program } = self.pair(socket)?;
        let handle = Handle::start(name, socket, ours, &mut self.running);
        self.sockets.insert(name, handle);
        self.names.send_modify(|names| {
            names.insert(name);
        });
        Ok(program)
    }

    fn pair(&mut self, socket: Socket) -> io::Result<Pair> {
        loop {
            let name = socket.named(self.next);
            self.next += 1;
            match Pair::new(name) {
                Err(why) if why.kind() == io::ErrorKind::AddrInUse => {}
                made => return made,
            }
        }
    }

    fn closed(&mut self, name: Name) {
        self.sockets.remove(&name);
        self.names.send_modify(|names| {
            names.remove(&name);
        });
    }
}
