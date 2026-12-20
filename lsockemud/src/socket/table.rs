// SPDX-License-Identifier: ISC

use std::collections::HashSet;
use std::io;
use std::os::fd::OwnedFd;

use rax25_wire::Name;
use tokio::sync::{mpsc, watch};

use super::{Handle, Socket};

#[derive(Clone)]
pub(crate) struct Table {
    commands: mpsc::Sender<Command>,
    live: watch::Receiver<HashSet<Name>>,
}

enum Command {}

impl Table {
    pub(crate) fn start() -> Self {
        let (commands, _) = mpsc::channel(1);
        let (_, live) = watch::channel(HashSet::new());
        Self { commands, live }
    }

    pub(crate) async fn open(&self, _socket: Socket) -> io::Result<OwnedFd> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(crate) async fn find(&self, _name: Name) -> Option<Handle> {
        None
    }

    pub(crate) fn live(&self) -> watch::Receiver<HashSet<Name>> {
        self.live.clone()
    }
}
