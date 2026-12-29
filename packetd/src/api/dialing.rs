// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;

use jiff::Timestamp;
use tokio::sync::{mpsc, oneshot};
use tonic::Status;
use urf::packet::calls::{Ax25, Cause, ConnectEvent, Netrom, Outcome, Protocol, Rose};
use urf::packet::link::{Attempt, Link};
use urf::packet::wire::{Local, Malformed, Settings};
use urf::station::{self, Pattern, Ssid};
use urf::{ax25, netrom, rose};

use super::calls::Table;
use super::circuit::Up;
use super::descriptor::Names;
use super::rings::{self, Ended, Reason, Rings, neighbor_linked};
use super::{Number, Refused};
use crate::pids::Carries;
use crate::session::{self, Clear, Received, Session};
use crate::switch::{self, Beneath};

pub(crate) trait Dials: Rings {
    fn source(name: &Self::Name, dial: &Self::Dial) -> Result<Self::Source, Malformed>;

    fn progress(
        said: session::Progress,
        dial: &Self::Dial,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<Self::Progress>;

    fn failed(why: session::Closed) -> Cause<Self::NotConnected>;
}

fn whole(station: Pattern, ssid: Option<Ssid>) -> Result<station::Id, Malformed> {
    match (station.ssid, ssid) {
        (Some(ssid), None) | (None, Some(ssid)) => Ok(station::Id::new(station.callsign, ssid)),
        (None, None) => Err(Malformed::new("dial.ssid", "the endpoint leaves its SSID open")),
        (Some(_), Some(_)) => Err(Malformed::new("dial.ssid", "the endpoint names its SSID")),
    }
}

fn attempt(number: u16, of: u16) -> Attempt {
    Attempt { number: number.into(), of: of.into() }
}

impl Dials for Ax25 {
    fn source(name: &ax25::wire::Name, dial: &ax25::wire::Dial) -> Result<station::Id, Malformed> {
        match (&name.role, &dial.behalf, dial.ssid) {
            (ax25::wire::Role::Station { station, .. }, None, ssid) => whole(*station, ssid),
            (ax25::wire::Role::CallsOnly(id), None, ssid) => whole((*id).into(), ssid),
            (ax25::wire::Role::Station { .. } | ax25::wire::Role::CallsOnly(_), Some(_), _) => {
                Err(Malformed::new("dial.source", "the endpoint is not a digipeater"))
            }
            (ax25::wire::Role::Digipeater(_), None, _) => Err(Malformed::new(
                "dial.source",
                "a call from a digipeater endpoint names the station it is placed for",
            )),
            (ax25::wire::Role::Digipeater(_), Some(_), Some(_)) => {
                Err(Malformed::new("dial.ssid", "a call placed for another station names no SSID"))
            }
            (ax25::wire::Role::Digipeater(_), Some(behalf), None) => Ok(behalf.source),
        }
    }

    fn progress(
        said: session::Progress,
        dial: &ax25::wire::Dial,
        _link: impl Fn(Beneath) -> Link,
    ) -> Option<ax25::wire::Progress> {
        match said {
            session::Progress::Attempt { number, of } => {
                Some(ax25::wire::Progress::Attempt(attempt(number, of)))
            }
            session::Progress::Negotiated(up) => {
                Some(ax25::wire::Progress::Negotiated(rings::effective(
                    &up,
                    rings::pid_given(&dial.options).unwrap_or(ax25::wire::ClientPid::TEXT),
                    &dial.options,
                )))
            }
            session::Progress::RepeatedBy(hop) => Some(ax25::wire::Progress::RepeatedBy(hop)),
            session::Progress::Linked(_) | session::Progress::Requested { .. } => None,
        }
    }

    fn failed(why: session::Closed) -> Cause<ax25::wire::NotConnected> {
        Cause::Protocol(match Ended::from(why).cause() {
            Cause::Local(why) => return Cause::Local(why),
            Cause::Protocol(Reason::TimedOut) => ax25::wire::NotConnected::TimedOut,
            Cause::Protocol(Reason::FrameReject) => ax25::wire::NotConnected::FrameReject,
            Cause::Protocol(
                Reason::Disconnected
                | Reason::AllAcknowledged
                | Reason::Reset
                | Reason::Shutdown
                | Reason::ShutdownUnacknowledged
                | Reason::Cleared { .. },
            ) => ax25::wire::NotConnected::Refused,
        })
    }
}

impl Dials for Netrom {
    fn source(
        name: &netrom::wire::Name,
        dial: &netrom::wire::Dial,
    ) -> Result<station::Id, Malformed> {
        match name {
            netrom::wire::Name::CallsOnly
            | netrom::wire::Name::Station { .. }
            | netrom::wire::Name::AnySsid(_) => Ok(dial.user),
            netrom::wire::Name::Datagrams { .. } => {
                Err(Malformed::new("endpoint", "an endpoint that lists families places no calls"))
            }
        }
    }

    fn progress(
        said: session::Progress,
        _dial: &netrom::wire::Dial,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<netrom::wire::Progress> {
        match said {
            session::Progress::Attempt { number, of } => {
                Some(netrom::wire::Progress::Attempt(attempt(number, of)))
            }
            session::Progress::Linked(through) => {
                Some(netrom::wire::Progress::Linked(neighbor_linked(through, link)))
            }
            session::Progress::Negotiated(_)
            | session::Progress::RepeatedBy(_)
            | session::Progress::Requested { .. } => None,
        }
    }

    fn failed(why: session::Closed) -> Cause<netrom::wire::NotConnected> {
        Cause::Protocol(match Ended::from(why).cause() {
            Cause::Local(why) => return Cause::Local(why),
            Cause::Protocol(Reason::TimedOut) => netrom::wire::NotConnected::TimedOut,
            Cause::Protocol(
                Reason::Disconnected
                | Reason::AllAcknowledged
                | Reason::Reset
                | Reason::FrameReject
                | Reason::Shutdown
                | Reason::ShutdownUnacknowledged
                | Reason::Cleared { .. },
            ) => netrom::wire::NotConnected::Refused,
        })
    }
}

impl Dials for Rose {
    fn source(
        name: &rose::wire::Name,
        _dial: &rose::wire::Dial,
    ) -> Result<rose::wire::Station, Malformed> {
        let ax25 = name.ax25().ok_or_else(|| {
            Malformed::new("endpoint", "an endpoint that names no callsign places no calls")
        })?;
        Ok(rose::wire::Station { address: name.address(), ax25 })
    }

    fn progress(
        said: session::Progress,
        _dial: &rose::wire::Dial,
        link: impl Fn(Beneath) -> Link,
    ) -> Option<rose::wire::Progress> {
        match said {
            session::Progress::Linked(through) => {
                Some(rose::wire::Progress::Linked(neighbor_linked(through, link)))
            }
            session::Progress::Requested { through, lci, random_number } => {
                let through = neighbor_linked(through, link);
                let requested = rose::wire::Requested { through, lci, random_number };
                Some(rose::wire::Progress::Requested(requested))
            }
            session::Progress::Attempt { .. }
            | session::Progress::Negotiated(_)
            | session::Progress::RepeatedBy(_) => None,
        }
    }

    fn failed(why: session::Closed) -> Cause<rose::wire::Cleared> {
        match why {
            session::Closed::Busy => Cause::Local(Local::NoRoom),
            _ => Ended::from(why).told::<Self>(),
        }
    }
}

type Established<P> = Box<dyn FnOnce(&session::Established) -> <P as Protocol>::Established + Send>;

pub(crate) struct Placed<P: Protocol> {
    pub(crate) session: Session,
    pub(crate) established: Established<P>,
    pub(crate) carries: Carries,
    pub(crate) live: Settings<P::Setting>,
}

#[derive(Debug)]
pub(crate) enum NotPlaced {
    Failed(Local),
    Refused(Status),
}

impl From<Status> for NotPlaced {
    fn from(refused: Status) -> Self {
        Self::Refused(refused)
    }
}

impl From<Malformed> for NotPlaced {
    fn from(malformed: Malformed) -> Self {
        Self::Refused(malformed.into())
    }
}

pub(crate) type Placing<P> = Pin<Box<dyn Future<Output = Result<Placed<P>, NotPlaced>> + Send>>;

type Rejecting = (Option<Clear>, oneshot::Sender<()>);

pub(crate) struct Asked<P: Protocol> {
    pub(crate) source: P::Source,
    pub(crate) dial: P::Dial,
}

pub(crate) struct Handle<P: Protocol> {
    rejects: mpsc::UnboundedSender<Rejecting>,
    asked: Arc<Asked<P>>,
    since: Timestamp,
}

impl<P: Protocol> Clone for Handle<P> {
    fn clone(&self) -> Self {
        Self { rejects: self.rejects.clone(), asked: Arc::clone(&self.asked), since: self.since }
    }
}

impl<P: Protocol> Handle<P> {
    pub(crate) fn asked(&self) -> &Asked<P> {
        &self.asked
    }

    pub(crate) fn since(&self) -> Timestamp {
        self.since
    }

    pub(crate) async fn reject(&self, clear: Option<Clear>) -> Option<()> {
        let (reply, replied) = oneshot::channel();
        self.rejects.send((clear, reply)).ok()?;
        replied.await.ok()
    }
}

pub(crate) struct Connecting<P: Dials> {
    events: mpsc::UnboundedReceiver<ConnectEvent<P>>,
    table: Arc<Table<P>>,
}

impl<P: Dials> Connecting<P> {
    pub(crate) async fn next(&mut self) -> Option<ConnectEvent<P>> {
        self.events.recv().await
    }
}

impl<P: Dials> Drop for Connecting<P> {
    fn drop(&mut self) {
        self.events.close();
        while let Ok(unread) = self.events.try_recv() {
            let_go(&self.table, &unread);
        }
    }
}

fn let_go<P: Dials>(table: &Table<P>, unread: &ConnectEvent<P>) {
    if let ConnectEvent::Outcome(outcome) = unread {
        table.let_go(outcome);
    }
}

pub(crate) struct Setup<P: Dials> {
    pub(crate) owner: Number,
    pub(crate) asked: Asked<P>,
    pub(crate) placed: Result<Placed<P>, Local>,
    pub(crate) table: Arc<Table<P>>,
    pub(crate) switch: switch::Handle,
}

struct Call<P: Dials> {
    names: Names,
    asked: Arc<Asked<P>>,
    rejects: mpsc::UnboundedReceiver<Rejecting>,
    events: mpsc::UnboundedSender<ConnectEvent<P>>,
    table: Arc<Table<P>>,
    switch: switch::Handle,
}

pub(crate) fn start<P: Dials>(setup: Setup<P>) -> Result<Connecting<P>, Refused> {
    let Setup { owner, asked, placed, table, switch } = setup;
    let (rejects, rejected) = mpsc::unbounded_channel();
    let (events, said) = mpsc::unbounded_channel();
    let asked = Arc::new(asked);
    let handle = Handle { rejects, asked: Arc::clone(&asked), since: Timestamp::now() };
    let (dialed, number) = table.dial(owner, handle)?;
    let _ = events.send(ConnectEvent::Dialing { dialed, number: number.0 });
    let connecting = Connecting { events: said, table: Arc::clone(&table) };
    let names = Names { number, owner };
    let call = Call { names, asked, rejects: rejected, events, table, switch };
    tokio::spawn(call.run(placed));
    Ok(connecting)
}

struct Over<P: Protocol> {
    outcome: Outcome<P>,
    reply: Option<oneshot::Sender<()>>,
}

impl<P: Protocol> From<Outcome<P>> for Over<P> {
    fn from(outcome: Outcome<P>) -> Self {
        Self { outcome, reply: None }
    }
}

impl<P: Protocol> From<Local> for Over<P> {
    fn from(why: Local) -> Self {
        Outcome::Failed(Cause::Local(why)).into()
    }
}

impl<P: Dials> Call<P> {
    async fn run(mut self, placed: Result<Placed<P>, Local>) {
        match placed {
            Ok(placed) => {
                let over = self.follow(placed).await;
                self.over(over);
            }
            Err(why) => self.over(why.into()),
        }
    }

    fn over(&self, Over { outcome, reply }: Over<P>) {
        self.table.forget_dialed(self.names.number);
        if let Err(unread) = self.events.send(ConnectEvent::Outcome(outcome)) {
            let_go(&self.table, &unread.0);
        }
        if let Some(reply) = reply {
            let _ = reply.send(());
        }
    }

    async fn follow(&mut self, placed: Placed<P>) -> Over<P> {
        let Placed { mut session, established, carries, live } = placed;
        loop {
            tokio::select! {
                biased;
                said = session.recv() => match said {
                    Some(Received::Progress(said)) => self.report(said),
                    Some(Received::Connected(up)) => {
                        session.set_all(&live).await;
                        let held = Up { session, heard: VecDeque::new(), inbound: false, carries };
                        let connected = self.table.connect(self.names, established(&up), held);
                        return connected
                            .map_or(Local::OwnerGone.into(), |up| Outcome::Connected(up).into());
                    }
                    Some(Received::Closed(why)) => return Outcome::Failed(P::failed(why)).into(),
                    Some(
                        Received::Data { .. }
                        | Received::Qualified(_)
                        | Received::Interrupt(_)
                        | Received::Reset(_)
                        | Received::Lost(_)
                        | Received::Dropped { .. },
                    ) => {}
                    None => return Local::Stopping.into(),
                },
                rejected = self.rejects.recv() => {
                    let Some((clear, reply)) = rejected else {
                        session.hang_up(None);
                        return Local::OwnerGone.into();
                    };
                    session.hang_up(clear);
                    return Over { reply: Some(reply), ..Local::Abandoned.into() };
                }
                () = self.events.closed() => {
                    session.hang_up(None);
                    return Local::Abandoned.into();
                }
            }
        }
    }

    fn report(&self, said: session::Progress) {
        let link = |beneath| self.switch.link_on(beneath);
        if let Some(progress) = P::progress(said, &self.asked.dial, link) {
            let _ = self.events.send(ConnectEvent::Progress(progress));
        }
    }
}

#[cfg(test)]
mod tests;
