// SPDX-License-Identifier: MIT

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
    links: BTreeMap<Via<port::Id>, Link<T>>,
}

/// What polling the links found: those that came up, and those gone.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Polled {
    pub(crate) up: Vec<Via<port::Id>>,
    pub(crate) lost: Vec<Via<port::Id>>,
}

impl<T> Links<T> {
    pub(crate) fn new(owner: Owner) -> Self {
        Self {
            owner,
            links: BTreeMap::new(),
        }
    }

    /// The link to `via`, placed if there is none, with `own` for what
    /// the protocol keeps of a new one.  Whether there is one to send
    /// on.
    pub(crate) fn open(
        &mut self,
        via: Via<port::Id>,
        switch: &switch::Handle,
        own: impl FnOnce() -> T,
    ) -> bool {
        if self.links.contains_key(&via) {
            return true;
        }
        let Some(local) = switch.identity_on(via.port) else {
            warn!(owner = self.owner.name(), port = %via.port, "no port to reach a neighbor on");
            return false;
        };
        match switch.place(via.id, local, Vec::new(), self.owner.served()) {
            Ok(session) => {
                info!(owner = self.owner.name(), neighbor = %via.id, port = %via.port,
                    "placing a link to a neighbor");
                let (reader, writer) = session.split();
                self.links.insert(
                    via,
                    Link {
                        reader,
                        writer,
                        up: false,
                        queued: VecDeque::new(),
                        own: own(),
                    },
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
        via: Via<port::Id>,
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
                    Link {
                        reader,
                        writer,
                        up: true,
                        queued: VecDeque::new(),
                        own: own(),
                    },
                );
            }
        }
    }

    /// Queue `bytes` for the link to `via`; whether there is one.
    pub(crate) fn queue(&mut self, via: Via<port::Id>, bytes: Bytes) -> bool {
        match self.links.get_mut(&via) {
            Some(link) => {
                link.queued.push_back(bytes);
                true
            }
            None => false,
        }
    }

    /// How much waits for the link to `via`.
    pub(crate) fn queued(&self, via: Via<port::Id>) -> usize {
        self.links.get(&via).map_or(0, |link| link.queued.len())
    }

    /// What is queued for `via` goes down its link while the link is
    /// up and takes it.  Whether the link turned out to be gone.
    pub(crate) fn flush(&mut self, via: Via<port::Id>) -> bool {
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
    pub(crate) fn flush_all(&mut self) -> Vec<Via<port::Id>> {
        let waiting: Vec<Via<port::Id>> = self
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
                    Ok(Some(Received::Connected)) => {
                        link.up = true;
                        polled.up.push(*via);
                    }
                    // Neither reaches an owner: data goes by the tap,
                    // and a reset is a session's.
                    Ok(Some(Received::Data { .. } | Received::Reset(_))) => {}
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
    pub(crate) fn forget(&mut self, via: Via<port::Id>) -> bool {
        let Some(link) = self.links.remove(&via) else {
            return false;
        };
        info!(owner = self.owner.name(), neighbor = %via.id, port = %via.port,
            queued = link.queued.len(), "link to neighbor gone");
        true
    }

    pub(crate) fn clear(&mut self) {
        self.links.clear();
    }

    /// What the protocol keeps of the link to `via`, while there is one.
    pub(crate) fn own(&self, via: Via<port::Id>) -> Option<&T> {
        self.links.get(&via).map(|link| &link.own)
    }

    pub(crate) fn own_mut(&mut self, via: Via<port::Id>) -> Option<&mut T> {
        self.links.get_mut(&via).map(|link| &mut link.own)
    }

    /// What the protocol keeps of every link.
    pub(crate) fn owns(&self) -> impl Iterator<Item = (Via<port::Id>, &T)> {
        self.links.iter().map(|(via, link)| (*via, &link.own))
    }

    pub(crate) fn owns_mut(&mut self) -> impl Iterator<Item = (Via<port::Id>, &mut T)> {
        self.links
            .iter_mut()
            .map(|(via, link)| (*via, &mut link.own))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Request;
    use protocol::station;

    fn via() -> Via<port::Id> {
        Via {
            id: station::Id::try_from("N7LEM").unwrap(),
            port: port::num(1),
        }
    }

    #[tokio::test]
    async fn what_is_queued_goes_down_the_link_once_it_is_up() {
        let mut links: Links<()> = Links::new(Owner::Netrom);
        let (attachment, session) = session::attach();
        links.adopt(via(), session, || ());
        assert!(links.queue(via(), Bytes::from_static(b"one")));
        assert_eq!(links.queued(via()), 1);
        assert!(!links.flush(via()), "the link is there");
        assert_eq!(links.queued(via()), 0, "adopted links are up already");
        assert!(matches!(
            attachment.requests().try_recv(),
            Ok(Request::Data { pid: protocol::ax25::Pid::NetRom, data }) if &data[..] == b"one"
        ));

        // A link gone is found gone by the flush.
        assert!(links.queue(via(), Bytes::from_static(b"two")));
        drop(attachment);
        assert!(links.flush(via()), "gone");
        assert!(links.forget(via()));
        assert!(!links.forget(via()), "forgotten once");
        assert!(!links.queue(via(), Bytes::from_static(b"three")), "no link");
    }

    #[tokio::test]
    async fn polling_hears_a_link_come_up_and_go() {
        let mut links: Links<u8> = Links::new(Owner::Rose);
        let (attachment, session) = session::attach();
        links.adopt(via(), session, || 7);
        assert_eq!(links.own(via()), Some(&7));
        assert_eq!(links.poll(), Polled::default(), "nothing said yet");
        attachment
            .room()
            .expect("the link is there")
            .expect("room")
            .send(Received::Connected);
        assert_eq!(
            links.poll(),
            Polled {
                up: vec![via()],
                lost: vec![]
            }
        );
        drop(attachment);
        assert_eq!(
            links.poll(),
            Polled {
                up: vec![],
                lost: vec![via()]
            }
        );
    }
}
