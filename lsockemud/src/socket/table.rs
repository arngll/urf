// SPDX-License-Identifier: ISC

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::OwnedFd;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;

use super::{Handle, Host, Socket};
use crate::pair::{Cookie, Pair};

const QUEUE: usize = 32;

#[derive(Clone)]
pub(crate) struct Table {
    commands: mpsc::Sender<Command>,
    live: watch::Receiver<HashSet<Cookie>>,
}

enum Command {
    Open { socket: Socket, reply: oneshot::Sender<io::Result<OwnedFd>> },
    Find { cookie: Cookie, reply: oneshot::Sender<Option<Handle>> },
}

impl Table {
    pub(crate) fn start(host: Host) -> Self {
        let (commands, received) = mpsc::channel(QUEUE);
        let (cookies, live) = watch::channel(HashSet::new());
        tokio::spawn(Live::new(host, cookies).run(received));
        Self { commands, live }
    }

    pub(crate) async fn open(&self, socket: Socket) -> io::Result<OwnedFd> {
        let (reply, replied) = oneshot::channel();
        let stopped =
            || io::Error::new(io::ErrorKind::BrokenPipe, "the table of sockets has stopped");
        self.commands.send(Command::Open { socket, reply }).await.map_err(|_| stopped())?;
        replied.await.map_err(|_| stopped())?
    }

    pub(crate) async fn find(&self, cookie: Cookie) -> Option<Handle> {
        let (reply, replied) = oneshot::channel();
        self.commands.send(Command::Find { cookie, reply }).await.ok()?;
        replied.await.ok()?
    }

    pub(crate) fn live(&self) -> watch::Receiver<HashSet<Cookie>> {
        self.live.clone()
    }
}

struct Live {
    host: Host,
    sockets: HashMap<Cookie, Handle>,
    running: JoinSet<Cookie>,
    cookies: watch::Sender<HashSet<Cookie>>,
}

impl Live {
    fn new(host: Host, cookies: watch::Sender<HashSet<Cookie>>) -> Self {
        Self { host, sockets: HashMap::new(), running: JoinSet::new(), cookies }
    }

    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        loop {
            tokio::select! {
                Some(Ok(cookie)) = self.running.join_next() => self.closed(cookie),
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
            Command::Find { cookie, reply } => {
                let _ = reply.send(self.sockets.get(&cookie).cloned());
            }
        }
    }

    fn open(&mut self, socket: Socket) -> io::Result<OwnedFd> {
        let Pair { cookie, ours, program } = Pair::new(socket.family(), socket.kind())?;
        let handle = Handle::start(cookie, socket, ours, self.host.clone(), &mut self.running);
        self.sockets.insert(cookie, handle);
        self.cookies.send_modify(|cookies| {
            cookies.insert(cookie);
        });
        Ok(program)
    }

    fn closed(&mut self, cookie: Cookie) {
        self.sockets.remove(&cookie);
        self.cookies.send_modify(|cookies| {
            cookies.remove(&cookie);
        });
    }
}
