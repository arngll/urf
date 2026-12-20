// SPDX-License-Identifier: ISC

use rax25_wire::Reply;
use rustix::io::Errno;
use tokio::sync::mpsc;

use crate::names::Lease;
use crate::pair::{Cookie, End};
use crate::socket::ax25::{Decision, Hold, Seqpacket};
use crate::socket::{Asking, Host, failed};

pub(crate) struct Socket {
    cookie: Cookie,
    state: Seqpacket,
    host: Host,
    end: End,
    _lease: Option<Lease>,
}

impl Socket {
    pub(crate) fn new(cookie: Cookie, state: Seqpacket, end: End, host: Host) -> Self {
        Self { cookie, state, host, end, _lease: None }
    }

    pub(crate) async fn run(mut self, mut asking: mpsc::Receiver<Asking>) {
        loop {
            tokio::select! {
                asking = asking.recv() => match asking {
                    Some(asking) => self.answer(asking).await,
                    None => return,
                },
                closed = self.end.incoming.closed() => {
                    if let Err(why) = closed {
                        tracing::warn!("socket {}: {why}", self.cookie);
                    }
                    return;
                }
            }
        }
    }

    async fn answer(&mut self, asking: Asking) {
        let Asking { call, uid, reply } = asking;
        let association = self.host.association(uid);
        let replied = match self.state.decide(call, association, &self.host.interfaces) {
            Decision::Reply(replied) => replied,
            Decision::Hold(hold) => self.hold(hold).await,
            Decision::Place(_)
            | Decision::ReplyAndPlace { .. }
            | Decision::ReplyAndChange { .. }
            | Decision::ReplyAndDiscard { .. } => failed(Errno::OPNOTSUPP),
        };
        let _ = reply.send(replied);
    }

    async fn hold(&mut self, hold: Hold) -> Reply {
        match self.host.names.hold((&hold).into()).await {
            Ok(lease) => {
                self._lease = Some(lease);
                self.state.bound(hold)
            }
            Err(errno) => failed(errno),
        }
    }
}
