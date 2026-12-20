// SPDX-License-Identifier: ISC

use std::io;

use rax25_wire::Reply;
use rustix::io::Errno;
use tokio::sync::{mpsc, oneshot};
use urf::packet::{Circuit, Dialing, Step};
use urf::wire::calls::Ax25;

use crate::linux;
use crate::names::Lease;
use crate::pair::{Cookie, End, Incoming, Received};
use crate::socket::ax25::{Decision, Hold, Owed, Place, Seqpacket};
use crate::socket::{Asking, Host, failed};

pub(crate) struct Socket {
    cookie: Cookie,
    state: Seqpacket,
    host: Host,
    end: End,
    _lease: Option<Lease>,
    link: Link,
}

enum Link {
    Idle,
    Placing(Placing),
    #[expect(dead_code)]
    Connected(Circuit<Ax25>),
}

struct Placing {
    dialing: Dialing<Ax25>,
    waiting: Option<oneshot::Sender<Reply>>,
}

enum Event {
    Asked(Option<Asking>),
    Connected(Circuit<Ax25>),
    Failed(Errno),
    Closed(io::Result<()>),
}

impl Socket {
    pub(crate) fn new(cookie: Cookie, state: Seqpacket, end: End, host: Host) -> Self {
        Self { cookie, state, host, end, _lease: None, link: Link::Idle }
    }

    pub(crate) async fn run(mut self, mut asking: mpsc::Receiver<Asking>) {
        loop {
            let event = tokio::select! {
                asking = asking.recv() => Event::Asked(asking),
                event = self.link.next(&self.end.incoming) => event,
            };
            match event {
                Event::Asked(Some(asking)) => self.answer(asking).await,
                Event::Asked(None) => return,
                Event::Connected(circuit) => self.connected(circuit).await,
                Event::Failed(errno) => self.failed(errno).await,
                Event::Closed(closed) => {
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
        match self.state.decide(call, association, &self.host.interfaces) {
            Decision::Reply(replied) => {
                let _ = reply.send(replied);
            }
            Decision::Hold(hold) => {
                let _ = reply.send(self.hold(hold).await);
            }
            Decision::Place(place) => self.place(place, Some(reply)).await,
            Decision::ReplyAndPlace { reply: replied, place } => {
                let _ = reply.send(replied);
                self.place(place, None).await;
            }
            Decision::ReplyAndChange { reply: replied, .. } => {
                let _ = reply.send(replied);
            }
            Decision::ReplyAndDiscard { reply: replied, count } => {
                self.discard(count).await;
                let _ = reply.send(replied);
            }
        }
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

    async fn place(&mut self, place: Place, waiting: Option<oneshot::Sender<Reply>>) {
        let Place { from, dial } = place;
        match self.host.names.dial(from, dial).await {
            Ok(dialing) => self.link = Link::Placing(Placing { dialing, waiting }),
            Err(why) => {
                let owed = self.state.failed(linux::ax25::error(&why));
                self.pay(owed, waiting).await;
            }
        }
    }

    async fn connected(&mut self, circuit: Circuit<Ax25>) {
        let waiting = self.link.waiting();
        self.link = Link::Connected(circuit);
        let owed = self.state.connected();
        self.pay(owed, waiting).await;
    }

    async fn failed(&mut self, errno: Errno) {
        let waiting = self.link.waiting();
        self.link = Link::Idle;
        let owed = self.state.failed(errno);
        self.pay(owed, waiting).await;
    }

    async fn pay(&mut self, owed: Owed, waiting: Option<oneshot::Sender<Reply>>) {
        match owed {
            Owed::Reply(reply) => {
                if let Some(waiting) = waiting {
                    let _ = waiting.send(reply);
                }
            }
            Owed::Discard { count } => self.discard(count).await,
            Owed::Nothing => {}
        }
    }

    async fn discard(&mut self, count: u32) {
        for _ in 0..count {
            match self.end.incoming.receive().await {
                Ok(Received::Message(_)) => {}
                Ok(Received::Closed) => return,
                Err(why) => {
                    tracing::warn!("socket {}: {why}", self.cookie);
                    return;
                }
            }
        }
    }
}

impl Link {
    async fn next(&mut self, incoming: &Incoming) -> Event {
        match self {
            Self::Idle | Self::Connected(_) => Event::Closed(incoming.closed().await),
            Self::Placing(placing) => placing.next(incoming).await,
        }
    }

    fn waiting(&mut self) -> Option<oneshot::Sender<Reply>> {
        match self {
            Self::Placing(placing) => placing.waiting.take(),
            Self::Idle | Self::Connected(_) => None,
        }
    }
}

impl Placing {
    async fn next(&mut self, incoming: &Incoming) -> Event {
        loop {
            tokio::select! {
                Some(step) = self.dialing.next() => match step {
                    Step::Dialing { .. } | Step::Progress(_) => {}
                    Step::Connected(circuit) => return Event::Connected(circuit),
                    Step::Failed(why) => return Event::Failed(linux::ax25::connect_failed(&why)),
                },
                closed = incoming.closed() => return Event::Closed(closed),
            }
        }
    }
}
