// SPDX-License-Identifier: ISC

use rax25_wire::{Name, Reply};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::{Asked, Socket};
use crate::pair::End;

#[derive(Clone)]
pub(crate) struct Handle {
    requests: mpsc::Sender<Asking>,
}

struct Asking {
    asked: Asked,
}

impl Handle {
    pub(crate) fn start(
        _name: Name,
        _socket: Socket,
        _end: End,
        _running: &mut JoinSet<Name>,
    ) -> Self {
        let (requests, _) = mpsc::channel(1);
        Self { requests }
    }

    pub(crate) async fn ask(&self, _asked: Asked) -> Option<Reply<'static>> {
        None
    }
}
