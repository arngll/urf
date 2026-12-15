// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::oneshot;
use urf::types::station;
use urf::wire::calls::{Ax25, Cause, Netrom, Protocol, Rose};
use urf::wire::link::Link;
use urf::wire::{Local, Via, ax25, netrom, rose};
use urf_protocol::ax25::Modulus;

use super::descriptor::Spoken;
use crate::listener::{Answer, Incoming, Kind};
use crate::port;
use crate::session::{self, Received};
use crate::switch::Discarded;

pub(crate) trait Rings: Protocol + Spoken {
    const KIND: Kind;
    const ANSWER_TIME: Duration;

    fn caller(call: Incoming, link: impl Fn(port::Num) -> Link) -> Option<(Self::Caller, Answer)>;

    fn rides_layer3(_caller: &Self::Caller) -> bool {
        false
    }

    fn ended(why: session::Closed) -> Cause<Self::Ended>;
}

fn local(why: session::Closed) -> Option<Local> {
    match why {
        session::Closed::LinkFailure => Some(Local::PortDown),
        session::Closed::DaemonShutdown => Some(Local::Stopping),
        session::Closed::NoRoute => Some(Local::NoRoute),
        session::Closed::AlreadyLinked | session::Closed::InternodeLink => {
            Some(Local::AlreadyLinked)
        }
        session::Closed::Normal
        | session::Closed::Reset
        | session::Closed::FrameReject
        | session::Closed::Timeout
        | session::Closed::Busy
        | session::Closed::Cleared { .. } => None,
    }
}

fn path<const MOST: usize>(mut hops: Vec<station::Id>) -> Via<MOST> {
    hops.truncate(MOST);
    Via::new(hops).unwrap_or(Via::DIRECT)
}

impl Rings for Ax25 {
    const KIND: Kind = Kind::Ax25;
    const ANSWER_TIME: Duration = Duration::from_secs(5);

    fn caller(call: Incoming, link: impl Fn(port::Num) -> Link) -> Option<(ax25::Caller, Answer)> {
        let (key, port, via, modulus, on_layer3_link, session) = match call {
            Incoming::Held { key, port, via, modulus, held } => {
                (key, port, via, modulus, false, Answer::Held(held))
            }
            Incoming::Link { key, port, via, modulus, session, on_layer3_link } => {
                (key, port, via, modulus, on_layer3_link, Answer::Up(session))
            }
            Incoming::Circuit { .. } | Incoming::Rose { .. } => return None,
        };
        let caller = ax25::Caller {
            remote: key.0,
            local: key.1,
            via: path(via),
            link: link(port),
            version: Some(match modulus {
                Modulus::Mod8 => ax25::Version::V2_0,
                Modulus::Mod128 => ax25::Version::V2_2,
            }),
            on_layer3_link,
        };
        Some((caller, session))
    }

    fn rides_layer3(caller: &ax25::Caller) -> bool {
        caller.on_layer3_link
    }

    fn ended(why: session::Closed) -> Cause<ax25::Ended> {
        local(why).map_or_else(
            || {
                Cause::Protocol(match why {
                    session::Closed::Timeout => ax25::Ended::TimedOut,
                    session::Closed::Reset => ax25::Ended::Reset,
                    session::Closed::FrameReject => ax25::Ended::FrameReject,
                    _ => ax25::Ended::Disconnected,
                })
            },
            Cause::Local,
        )
    }
}

impl Rings for Netrom {
    const KIND: Kind = Kind::Netrom;
    const ANSWER_TIME: Duration = Duration::from_secs(30);

    fn caller(
        call: Incoming,
        link: impl Fn(port::Num) -> Link,
    ) -> Option<(netrom::Caller, Answer)> {
        let Incoming::Circuit { port, node, user, dialled, window, neighbor, held, .. } = call
        else {
            return None;
        };
        let caller = netrom::Caller {
            remote: netrom::Address { node, user },
            local: dialled,
            window: u32::from(window),
            through: ax25::NeighborLinked { neighbor, link: link(port) },
        };
        Some((caller, Answer::Held(held)))
    }

    fn ended(why: session::Closed) -> Cause<netrom::Ended> {
        local(why).map_or_else(
            || {
                Cause::Protocol(match why {
                    session::Closed::Timeout => netrom::Ended::TimedOut,
                    _ => netrom::Ended::Disconnected,
                })
            },
            Cause::Local,
        )
    }
}

impl Rings for Rose {
    const KIND: Kind = Kind::Rose;
    const ANSWER_TIME: Duration = Duration::from_secs(60);

    fn caller(call: Incoming, link: impl Fn(port::Num) -> Link) -> Option<(rose::Caller, Answer)> {
        let Incoming::Rose { port, called, callsign, calling, user, via, neighbor, held } = call
        else {
            return None;
        };
        let caller = rose::Caller {
            remote: rose::Station { address: calling, callsign: user },
            local: rose::Station { address: called, callsign },
            via: path(via),
            through: ax25::NeighborLinked { neighbor, link: link(port) },
        };
        Some((caller, Answer::Held(held)))
    }

    fn ended(why: session::Closed) -> Cause<rose::Cleared> {
        let (cause, failed_at) = match why {
            session::Closed::Cleared { cause, diagnostic, failed_at } => {
                (rose::Cause { cause, diagnostic }, failed_at)
            }
            _ => (rose::Cause { cause: 0, diagnostic: 0 }, None),
        };
        let failed_at =
            failed_at.map(|at| rose::Station { address: at.address, callsign: at.call });
        let timed_out = why == session::Closed::Timeout;
        local(why).map_or(
            Cause::Protocol(rose::Cleared { cause, local: timed_out, failed_at }),
            Cause::Local,
        )
    }
}

const HEARD_MOST: usize = session::UP_CAPACITY;

pub(crate) struct Waiting {
    answer: Option<Answer>,
    heard: VecDeque<Received>,
    discarded: Option<Arc<Discarded>>,
}

impl Waiting {
    pub(crate) fn new(answer: Answer, discarded: Option<Arc<Discarded>>) -> Self {
        Self { answer: Some(answer), heard: VecDeque::new(), discarded }
    }

    async fn abandoned(&mut self) -> session::Closed {
        match &mut self.answer {
            Some(Answer::Held(held)) => held.abandoned().await,
            Some(Answer::Up(session)) => loop {
                if self.heard.len() >= HEARD_MOST {
                    session.ended().await;
                }
                match session.recv().await {
                    Some(Received::Closed(why)) => return why,
                    Some(received) => self.heard.push_back(received),
                    None => return session::Closed::DaemonShutdown,
                }
            },
            None => std::future::pending().await,
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let (Some(Answer::Up(mut session)), Some(discarded)) =
            (self.answer.take(), self.discarded.take())
        else {
            return;
        };
        session.close();
        let unread = std::iter::from_fn(|| session.read_now());
        for received in self.heard.drain(..).chain(unread) {
            if let Received::Data { data, .. } = received {
                discarded.text(&data);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Over<E> {
    Unanswered,
    Abandoned(Cause<E>),
}

pub(crate) async fn ring<P: Rings>(
    mut waiting: Waiting,
    answer_time: impl Future<Output = ()>,
    end: oneshot::Receiver<Local>,
) -> Over<P::Ended> {
    tokio::select! {
        biased;
        why = waiting.abandoned() => Over::Abandoned(P::ended(why)),
        why = end => Over::Abandoned(Cause::Local(why.unwrap_or(Local::Stopping))),
        () = answer_time => Over::Unanswered,
    }
}
