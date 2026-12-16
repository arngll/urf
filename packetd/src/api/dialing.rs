// SPDX-License-Identifier: ISC

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::Arc;

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tonic::Status;
use urf::wire::ax25::{self, NeighborLinked};
use urf::wire::calls::{Ax25, Cause, DialEvent, Netrom, Outcome, Protocol, RequestId, Rose};
use urf::wire::link::{Attempt, Link};
use urf::wire::{Found, Local, netrom, rose};

use super::calls::{Table, Underway};
use super::circuit::Up;
use super::rings::{self, Rings};
use super::{Number, Refused};
use crate::port;
use crate::session::{self, Clear, Received, Session};
use crate::switch::{self, Beneath};
use crate::sync::{Mutex, MutexGuard};

pub(crate) trait Dials: Rings {
    fn progress(
        said: session::Progress,
        dial: &Self::Dial,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<Self::Progress>;

    fn failed(why: session::Closed) -> Cause<Self::NotConnected>;
}

fn attempt(number: u16, of: u16) -> Attempt {
    Attempt { number: number.into(), of: of.into() }
}

impl Dials for Ax25 {
    fn progress(
        said: session::Progress,
        dial: &ax25::Dial,
        _link: impl Fn(Beneath) -> Link,
    ) -> Option<ax25::Progress> {
        match said {
            session::Progress::Attempt { number, of } => {
                Some(ax25::Progress::Attempt(attempt(number, of)))
            }
            session::Progress::Negotiated(up) => {
                Some(ax25::Progress::Negotiated(rings::effective(&up, &dial.options)))
            }
            session::Progress::RepeatedBy(hop) => Some(ax25::Progress::RepeatedBy(hop)),
            session::Progress::Linked(_) => None,
        }
    }

    fn failed(why: session::Closed) -> Cause<ax25::NotConnected> {
        let ended = match why {
            session::Closed::Timeout => ax25::NotConnected::TimedOut,
            session::Closed::FrameReject => ax25::NotConnected::FrameReject,
            _ => ax25::NotConnected::Refused,
        };
        rings::local(why).map_or(Cause::Protocol(ended), Cause::Local)
    }
}

impl Dials for Netrom {
    fn progress(
        said: session::Progress,
        _dial: &netrom::Dial,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<netrom::Progress> {
        match said {
            session::Progress::Attempt { number, of } => {
                Some(netrom::Progress::Attempt(attempt(number, of)))
            }
            session::Progress::Linked(via) => {
                let link = link(Beneath::Neighbor(via));
                Some(netrom::Progress::Linked(NeighborLinked { neighbor: via.id, link }))
            }
            session::Progress::Negotiated(_) | session::Progress::RepeatedBy(_) => None,
        }
    }

    fn failed(why: session::Closed) -> Cause<netrom::NotConnected> {
        let ended = match why {
            session::Closed::Timeout => netrom::NotConnected::TimedOut,
            _ => netrom::NotConnected::Refused,
        };
        rings::local(why).map_or(Cause::Protocol(ended), Cause::Local)
    }
}

impl Dials for Rose {
    fn progress(
        said: session::Progress,
        _dial: &rose::Dial,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<rose::Progress> {
        match said {
            session::Progress::Linked(via) => {
                let link = link(Beneath::Neighbor(via));
                Some(rose::Progress::Linked(NeighborLinked { neighbor: via.id, link }))
            }
            session::Progress::Attempt { .. }
            | session::Progress::Negotiated(_)
            | session::Progress::RepeatedBy(_) => None,
        }
    }

    fn failed(why: session::Closed) -> Cause<rose::Cleared> {
        match why {
            session::Closed::Busy => Cause::Local(Local::NoRoom),
            _ => Self::ended(why),
        }
    }
}

type Established<P> = Box<dyn FnOnce(&session::Established) -> <P as Protocol>::Established + Send>;

pub(crate) struct Placed<P: Protocol> {
    pub(crate) session: Session,
    pub(crate) established: Established<P>,
}

#[derive(Debug)]
pub(crate) enum NotPlaced {
    Failed(Local),
    Refused(Status),
}

pub(crate) type Placing<P> = Pin<Box<dyn Future<Output = Result<Placed<P>, NotPlaced>> + Send>>;

pub(crate) struct Following<P: Protocol> {
    pub(crate) events: mpsc::UnboundedSender<DialEvent<P>>,
    pub(crate) replaced: CancellationToken,
}

type Followed = oneshot::Sender<Result<(), Status>>;

enum Command<P: Protocol> {
    Follow(Following<P>, Followed),
    Reject(Option<Clear>, oneshot::Sender<Found>),
}

pub(crate) struct Handle<P: Protocol> {
    commands: mpsc::UnboundedSender<Command<P>>,
    dial: Arc<P::Dial>,
    underway: Underway,
}

impl<P: Protocol> Clone for Handle<P> {
    fn clone(&self) -> Self {
        Self {
            commands: self.commands.clone(),
            dial: Arc::clone(&self.dial),
            underway: self.underway.clone(),
        }
    }
}

impl<P: Protocol> Handle<P> {
    pub(crate) fn asks_for(&self, dial: &P::Dial) -> bool {
        *self.dial == *dial
    }

    pub(crate) fn underway(&self) -> Option<(P::Dial, Timestamp)> {
        self.underway.since().map(|since| ((*self.dial).clone(), since))
    }

    pub(crate) fn follow(&self, following: Following<P>) -> oneshot::Receiver<Result<(), Status>> {
        let (reply, replied) = oneshot::channel();
        let _ = self.commands.send(Command::Follow(following, reply));
        replied
    }

    pub(crate) async fn reject(&self, clear: Option<Clear>) -> Result<Found, Refused> {
        let (reply, replied) = oneshot::channel();
        self.commands.send(Command::Reject(clear, reply)).map_err(|_| Refused::Forgotten)?;
        replied.await.map_err(|_| Refused::Forgotten)
    }
}

#[derive(Default)]
pub(crate) struct Requests(Mutex<HashMap<(Number, RequestId), Number>>);

pub(crate) type Request = (Number, RequestId);

impl Requests {
    pub(crate) fn held(&self) -> MutexGuard<'_, HashMap<Request, Number>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn reap(&self, client: Number) {
        self.held().retain(|(owner, _), _| *owner != client);
    }
}

struct Report<P: Protocol> {
    dialing: DialEvent<P>,
    latest: Option<P::Progress>,
    outcome: Option<Outcome<P>>,
    following: Option<Following<P>>,
}

impl<P: Protocol> Report<P> {
    fn follow(&mut self, following: Following<P>) {
        if let Some(old) = self.following.take() {
            old.replaced.cancel();
        }
        let stands = match (&self.outcome, &self.latest) {
            (Some(outcome), _) => Some(DialEvent::Outcome(outcome.clone())),
            (None, latest) => latest.clone().map(DialEvent::Progress),
        };
        for event in std::iter::once(self.dialing.clone()).chain(stands) {
            let _ = following.events.send(event);
        }
        self.following = self.outcome.is_none().then_some(following);
    }

    fn progress(&mut self, progress: P::Progress) {
        if let Some(following) = &self.following {
            let _ = following.events.send(DialEvent::Progress(progress.clone()));
        }
        self.latest = Some(progress);
    }

    fn over(&mut self, outcome: Outcome<P>) {
        if let Some(following) = self.following.take() {
            let _ = following.events.send(DialEvent::Outcome(outcome.clone()));
        }
        self.outcome = Some(outcome);
    }

    fn found(&self) -> Found {
        match self.outcome {
            Some(Outcome::Connected(_)) => Found::Connected,
            Some(Outcome::Failed(_)) => Found::Ended,
            None => Found::Live,
        }
    }

    fn answer(&mut self, command: Command<P>) {
        match command {
            Command::Follow(following, reply) => {
                self.follow(following);
                let _ = reply.send(Ok(()));
            }
            Command::Reject(_, reply) => drop(reply.send(self.found())),
        }
    }
}

pub(crate) struct Setup<P: Dials> {
    pub(crate) request: Request,
    pub(crate) dial: P::Dial,
    pub(crate) placing: Placing<P>,
    pub(crate) table: Arc<Table<P>>,
    pub(crate) requests: Arc<Requests>,
    pub(crate) switch: switch::Handle,
}

struct Call<P: Dials> {
    number: Number,
    request: Request,
    dial: Arc<P::Dial>,
    commands: mpsc::UnboundedReceiver<Command<P>>,
    table: Arc<Table<P>>,
    requests: Arc<Requests>,
    switch: switch::Handle,
    underway: Underway,
}

pub(crate) fn start<P: Dials>(
    setup: Setup<P>,
    retention: impl Future<Output = ()> + Send + 'static,
) -> Result<(Number, Handle<P>), Refused> {
    let Setup { request, dial, placing, table, requests, switch } = setup;
    let (commands, received) = mpsc::unbounded_channel();
    let dial = Arc::new(dial);
    let underway = Underway::begin();
    let handle = Handle { commands, dial: Arc::clone(&dial), underway: underway.clone() };
    let (dialed, number) = table.dial(request.0, handle.clone())?;
    let dialing = DialEvent::Dialing { dialed, number: number.0 };
    let call =
        Call { number, request, dial, commands: received, table, requests, switch, underway };
    tokio::spawn(call.run(dialing, placing, retention));
    Ok((number, handle))
}

enum Over<P: Protocol> {
    Outcome(Outcome<P>),
    Abandoned(oneshot::Sender<Found>),
    OwnerGone,
}

impl<P: Dials> Call<P> {
    async fn run(
        mut self,
        dialing: DialEvent<P>,
        placing: Placing<P>,
        retention: impl Future<Output = ()>,
    ) {
        let mut report = Report { dialing, latest: None, outcome: None, following: None };
        let over = match placing.await {
            Ok(placed) => self.follow_up(placed, &mut report).await,
            Err(NotPlaced::Failed(why)) => Over::Outcome(Outcome::Failed(Cause::Local(why))),
            Err(NotPlaced::Refused(why)) => return self.refuse(&why),
        };
        self.underway.end();
        match over {
            Over::Outcome(outcome) => report.over(outcome),
            Over::Abandoned(reply) => {
                report.over(Outcome::Failed(Cause::Local(Local::Abandoned)));
                let _ = reply.send(Found::Live);
            }
            Over::OwnerGone => {
                return report.over(Outcome::Failed(Cause::Local(Local::OwnerGone)));
            }
        }
        self.remembered(report, retention).await;
    }

    async fn follow_up(&mut self, placed: Placed<P>, report: &mut Report<P>) -> Over<P> {
        let Placed { mut session, established } = placed;
        loop {
            tokio::select! {
                biased;
                said = session.recv() => match said {
                    Some(Received::Progress(said)) => {
                        let link = |beneath| self.switch.link_on(beneath);
                        if let Some(progress) = P::progress(said, &self.dial, link) {
                            report.progress(progress);
                        }
                    }
                    Some(Received::Connected(up)) => {
                        let held = Up { session, heard: VecDeque::new(), inbound: false };
                        let connected =
                            self.table.connect(self.request.0, established(&up), held);
                        return connected.map_or(Over::OwnerGone, |connected| {
                            Over::Outcome(Outcome::Connected(connected))
                        });
                    }
                    Some(Received::Closed(why)) => {
                        return Over::Outcome(Outcome::Failed(P::failed(why)));
                    }
                    Some(
                        Received::Data { .. }
                        | Received::Qualified(_)
                        | Received::Reset(_)
                        | Received::Lost(_),
                    ) => {}
                    None => return Over::Outcome(Outcome::Failed(Cause::Local(Local::Stopping))),
                },
                command = self.commands.recv() => match command {
                    Some(Command::Reject(clear, reply)) => {
                        session.hang_up(clear);
                        return Over::Abandoned(reply);
                    }
                    Some(command) => report.answer(command),
                    None => {
                        session.hang_up(None);
                        return Over::OwnerGone;
                    }
                },
            }
        }
    }

    fn forget(&self) {
        self.requests.held().remove(&self.request);
        self.table.forget_dialed(self.number);
    }

    fn refuse(mut self, why: &Status) {
        self.forget();
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Follow(_, reply) => drop(reply.send(Err(why.clone()))),
                Command::Reject(_, reply) => drop(reply.send(Found::Ended)),
            }
        }
    }

    async fn remembered(mut self, mut report: Report<P>, retention: impl Future<Output = ()>) {
        let mut retention = std::pin::pin!(retention);
        loop {
            tokio::select! {
                () = &mut retention => break,
                command = self.commands.recv() => match command {
                    Some(command) => report.answer(command),
                    None => return,
                },
            }
        }
        self.forget();
        while let Ok(command) = self.commands.try_recv() {
            report.answer(command);
        }
    }
}

#[cfg(test)]
mod tests;
