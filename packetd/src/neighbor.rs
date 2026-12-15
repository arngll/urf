// SPDX-License-Identifier: ISC

//! The links to neighbor nodes a network layer sends on.
//!
//! A link is placed when something first has to reach the neighbor,
//! queued for until it is up, flushed while it takes what is queued,
//! and forgotten when it goes.  The router and ROSE each had a copy
//! of all of that beside what each keeps of its own about a neighbor
//! (ukza-1nl.20).

use std::collections::{BTreeMap, VecDeque};

use bytes::Bytes;
use protocol::netrom::routing::Via;
use tracing::{info, warn};

use crate::port;
use crate::session::{self, NotTaken, Received};
use crate::switch::{self, Owner};

/// A link to a neighbor: the owner's end of it, what waits for it,
/// and what the protocol keeps of its own.
struct Link<T> {
    reader: session::Reader,
    writer: session::Writer,
    /// The link is up: what is queued may go.
    up: bool,
    queued: VecDeque<Bytes>,
    own: T,
}

/// The links an owner has to its neighbors, by the neighbor and the
/// port it is reached on.
pub(crate) struct Links<T> {
    owner: Owner,
    links: BTreeMap<Via<port::Num>, Link<T>>,
}

/// What polling the links found: those that came up, and those gone.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Polled {
    pub(crate) up: Vec<Via<port::Num>>,
    pub(crate) lost: Vec<Via<port::Num>>,
}

pub(crate) trait Linked<T> {
    fn links(&mut self) -> &mut Links<T>;

    fn link_up(&mut self, via: Via<port::Num>);

    /// The link to a neighbor is gone, and with it every call on it.
    fn link_lost(&mut self, via: Via<port::Num>);

    /// What waits for any link that is up goes down it while it takes
    /// it.
    fn flush_all(&mut self) {
        for via in self.links().flush_all() {
            self.link_lost(via);
        }
    }

    /// What is queued for a neighbor goes down its link while the link
    /// takes it.
    fn flush(&mut self, via: Via<port::Num>) {
        if self.links().flush(via) {
            self.link_lost(via);
        }
    }

    /// What the neighbor links have said: up, or gone.
    fn poll_links(&mut self) {
        let polled = self.links().poll();
        for via in polled.up {
            self.link_up(via);
        }
        for via in polled.lost {
            self.link_lost(via);
        }
    }
}

impl<T> Links<T> {
    pub(crate) fn new(owner: Owner) -> Self {
        Self { owner, links: BTreeMap::new() }
    }

    /// The link to `via`, placed if there is none, with `own` for what
    /// the protocol keeps of a new one.  Whether there is one to send
    /// on.
    pub(crate) fn open(
        &mut self,
        via: Via<port::Num>,
        switch: &switch::Handle,
        own: impl FnOnce() -> T,
    ) -> bool {
        self.open_trying(via, switch, None, own)
    }

    pub(crate) fn open_trying(
        &mut self,
        via: Via<port::Num>,
        switch: &switch::Handle,
        tries: Option<std::num::NonZeroU8>,
        own: impl FnOnce() -> T,
    ) -> bool {
        if self.links.contains_key(&via) {
            return true;
        }
        let Some(local) = switch.identity_on(via.port) else {
            warn!(owner = self.owner.name(), port = %via.port, "no port to reach a neighbor on");
            return false;
        };
        match switch.place_trying(via.id, local, tries, self.owner.served()) {
            Ok(session) => {
                info!(owner = self.owner.name(), neighbor = %via.id, port = %via.port,
                    "placing a link to a neighbor");
                let (reader, writer) = session.split();
                self.links.insert(
                    via,
                    Link { reader, writer, up: false, queued: VecDeque::new(), own: own() },
                );
                true
            }
            Err(why) => {
                warn!(owner = self.owner.name(), neighbor = %via.id, port = %via.port, ?why,
                    "cannot place a link");
                false
            }
        }
    }

    /// A link the neighbor placed, up already: the owner's end came
    /// with the first frame off it.  A link already known keeps what
    /// it queued and what the protocol keeps of it.
    pub(crate) fn adopt(
        &mut self,
        via: Via<port::Num>,
        session: session::Session,
        own: impl FnOnce() -> T,
    ) {
        let (reader, writer) = session.split();
        match self.links.get_mut(&via) {
            Some(link) => {
                link.reader = reader;
                link.writer = writer;
                link.up = true;
            }
            None => {
                self.links.insert(
                    via,
                    Link { reader, writer, up: true, queued: VecDeque::new(), own: own() },
                );
            }
        }
    }

    /// Queue `bytes` for the link to `via`; whether there is one.
    pub(crate) fn queue(&mut self, via: Via<port::Num>, bytes: Bytes) -> bool {
        match self.links.get_mut(&via) {
            Some(link) => {
                link.queued.push_back(bytes);
                true
            }
            None => false,
        }
    }

    /// Whether the link to `via` is up: adopted, or placed and heard
    /// to connect.
    pub(crate) fn is_up(&self, via: Via<port::Num>) -> bool {
        self.links.get(&via).is_some_and(|link| link.up)
    }

    /// How much waits for the link to `via`.
    pub(crate) fn queued(&self, via: Via<port::Num>) -> usize {
        self.links.get(&via).map_or(0, |link| link.queued.len())
    }

    /// What is queued for `via` goes down its link while the link is
    /// up and takes it.  Whether the link turned out to be gone.
    pub(crate) fn flush(&mut self, via: Via<port::Num>) -> bool {
        let Some(link) = self.links.get_mut(&via) else {
            return false;
        };
        if !link.up {
            return false;
        }
        while let Some(bytes) = link.queued.pop_front() {
            match link.writer.try_send(self.owner.pid(), bytes) {
                Ok(()) => {}
                Err(NotTaken::Full(bytes)) => {
                    link.queued.push_front(bytes);
                    return false;
                }
                Err(NotTaken::Gone) => return true,
            }
        }
        false
    }

    /// What waits for any link that is up goes down it while it takes
    /// it: a link that had no room gets another try each turn.  The
    /// links found gone.
    pub(crate) fn flush_all(&mut self) -> Vec<Via<port::Num>> {
        let waiting: Vec<Via<port::Num>> = self
            .links
            .iter()
            .filter(|(_, link)| link.up && !link.queued.is_empty())
            .map(|(via, _)| *via)
            .collect();
        waiting.into_iter().filter(|via| self.flush(*via)).collect()
    }

    /// What the links have said: up, or gone.
    pub(crate) fn poll(&mut self) -> Polled {
        let mut polled = Polled::default();
        for (via, link) in &mut self.links {
            loop {
                match link.reader.try_recv() {
                    Ok(Some(Received::Connected(_))) => {
                        link.up = true;
                        polled.up.push(*via);
                    }
                    // Neither reaches an owner: data goes by the tap,
                    // and a reset is a session's.
                    Ok(Some(
                        Received::Progress(_)
                        | Received::Data { .. }
                        | Received::Qualified(_)
                        | Received::Reset(_)
                        | Received::Lost(_),
                    )) => {}
                    Ok(Some(Received::Closed(_))) | Err(session::Gone) => {
                        polled.lost.push(*via);
                        break;
                    }
                    Ok(None) => break,
                }
            }
        }
        polled
    }

    /// Forget the link to `via`, saying so; whether there was one.
    pub(crate) fn forget(&mut self, via: Via<port::Num>) -> bool {
        let Some(link) = self.links.remove(&via) else {
            return false;
        };
        info!(owner = self.owner.name(), neighbor = %via.id, port = %via.port,
            queued = link.queued.len(), "link to neighbor gone");
        true
    }

    pub(crate) fn close(&mut self, via: Via<port::Num>) {
        if let Some(link) = self.links.remove(&via) {
            let _ = link.writer.disconnect();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.links.clear();
    }

    /// What the protocol keeps of the link to `via`, while there is one.
    pub(crate) fn own(&self, via: Via<port::Num>) -> Option<&T> {
        self.links.get(&via).map(|link| &link.own)
    }

    pub(crate) fn own_mut(&mut self, via: Via<port::Num>) -> Option<&mut T> {
        self.links.get_mut(&via).map(|link| &mut link.own)
    }

    /// What the protocol keeps of every link.
    pub(crate) fn owns(&self) -> impl Iterator<Item = (Via<port::Num>, &T)> {
        self.links.iter().map(|(via, link)| (*via, &link.own))
    }

    pub(crate) fn owns_mut(&mut self) -> impl Iterator<Item = (Via<port::Num>, &mut T)> {
        self.links.iter_mut().map(|(via, link)| (*via, &mut link.own))
    }
}

#[cfg(test)]
mod tests;
