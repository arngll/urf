// SPDX-License-Identifier: ISC

//! The links to neighbor nodes a network layer sends on.
//!
//! A link is placed when something first has to reach the neighbor,
//! queued for until it is up, flushed while it takes what is queued,
//! and forgotten when it goes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::NonZeroU8;
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::ax25::segment::SegmentSession;
use protocol::netrom::routing::Via;
use tracing::{info, warn};
use urf::ax25;
use urf::station;
use urf_protocol::ax25::Pid;

use crate::port;
use crate::session::{self, NotTaken, Received, Sending};
use crate::switch::{self, LinkKey, Owner};
use crate::timers::Timers;

pub(crate) const QUIET: Duration = Duration::from_secs(300);

pub(crate) const RELINK_TRIES: NonZeroU8 = NonZeroU8::new(2).expect("two");

/// A link to a neighbor: the owner's end of it, what waits for it,
/// and what the protocol keeps of its own.
struct Link<T> {
    local: station::Id,
    reader: session::Reader,
    writer: session::Writer,
    /// The link is up: what is queued may go.
    up: bool,
    queued: VecDeque<Queued>,
    quiet_since: Option<Instant>,
    let_go: bool,
    came_up_with: Option<session::Effective>,
    own: T,
}

#[derive(Debug, PartialEq, Eq)]
enum Queued {
    Frame(Bytes),
    Turn,
}

pub(crate) struct Turn {
    room: session::Room,
    pid: Pid,
}

impl Turn {
    pub(crate) fn send(self, data: Bytes) {
        let _ = self.room.ask(session::Request::Data { pid: self.pid, data });
    }
}

impl<T: Default> Link<T> {
    fn new(local: station::Id, session: session::Session, up: bool) -> Self {
        let (reader, writer) = session.split();
        let queued = VecDeque::new();
        Self {
            local,
            reader,
            writer,
            up,
            queued,
            quiet_since: None,
            let_go: false,
            came_up_with: None,
            own: T::default(),
        }
    }

    fn effective(&self) -> Option<session::Effective> {
        self.reader.figures().link.or(self.came_up_with)
    }

    fn stream_size(&self) -> Option<u16> {
        u16::try_from(self.reader.figures().effective_packet_size?.get()).ok()
    }
}

struct Carried {
    n1: u16,
    paclen: u16,
    stream_size: u16,
    segments: bool,
}

impl Carried {
    fn unit_in(&self, longest_frame: u16) -> usize {
        if self.segments {
            SegmentSession::largest_unit(longest_frame)
        } else {
            usize::from(longest_frame)
        }
    }

    fn stream_unit(&self) -> usize {
        if self.stream_size < self.paclen {
            usize::from(self.stream_size)
        } else {
            self.unit_in(self.paclen)
        }
    }
}

/// The links an owner has to its neighbors, by the neighbor and the
/// port it is reached on.
pub(crate) struct Links<T> {
    owner: Owner,
    local: station::Id,
    links: BTreeMap<Via<port::Num>, Link<T>>,
    kept: BTreeSet<Via<port::Num>>,
    relinks: Timers<Via<port::Num>>,
}

/// What polling the links found: those that came up, those that
/// started over, and those gone.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Polled {
    pub(crate) up: Vec<Via<port::Num>>,
    pub(crate) reset: BTreeSet<Via<port::Num>>,
    pub(crate) lost: Vec<Via<port::Num>>,
    pub(crate) ended: Vec<Via<port::Num>>,
}

pub(crate) trait Linked<T: Default> {
    const FIRST_TRIES: Option<NonZeroU8>;

    fn links(&mut self) -> &mut Links<T>;

    fn switch(&self) -> &switch::Handle;

    fn now(&self) -> Instant;

    fn relink_after(&self) -> Duration;

    fn link_up(&mut self, via: Via<port::Num>);

    fn link_reset(&mut self, via: Via<port::Num>) {
        self.link_up(via);
    }

    /// The link to a neighbor is gone, and with it every call on it.
    fn link_lost(&mut self, via: Via<port::Num>);

    fn link_ended(&mut self, via: Via<port::Num>) {
        self.links().forget(via);
        self.relink_later(via);
    }

    fn uses(&self, via: Via<port::Num>) -> bool;

    fn keep_up(&mut self, via: Via<port::Num>) {
        self.links().keep(via);
        if self.switch().ports_started() {
            self.place_kept(via, Self::FIRST_TRIES);
        }
    }

    fn place_every_kept(&mut self) {
        for via in self.links().kept().clone() {
            self.place_kept(via, Self::FIRST_TRIES);
        }
    }

    fn place_link(&mut self, via: Via<port::Num>, tries: Option<NonZeroU8>) -> bool {
        let switch = self.switch().clone();
        self.links().open(via, &switch, tries)
    }

    fn place_kept(&mut self, via: Via<port::Num>, tries: Option<NonZeroU8>) {
        if !self.place_link(via, tries) {
            self.relink_later(via);
        }
    }

    fn relink_later(&mut self, via: Via<port::Num>) {
        let at = self.now() + self.relink_after();
        self.links().relink_at(via, at);
    }

    fn relink_due(&mut self) {
        let now = self.now();
        while let Some(via) = self.links().take_relink_due(now) {
            self.place_kept(via, Some(RELINK_TRIES));
        }
    }

    fn let_go_of_unused(&mut self) {
        let now = self.now();
        for via in self.links().quiet(now) {
            if !self.links().is_kept(via) && !self.uses(via) {
                self.links().let_go(via);
            }
        }
    }

    /// What waits for any link that is up goes down it while it takes
    /// it.
    fn flush_all(&mut self) {
        for via in self.links().waiting() {
            self.flush(via);
        }
    }

    /// What is queued for a neighbor goes down its link while the link
    /// takes it.
    fn flush(&mut self, via: Via<port::Num>) {
        loop {
            if self.links().flush(via) {
                return self.link_lost(via);
            }
            let Some(turn) = self.links().take_turn(via) else {
                return;
            };
            self.turn(via, turn);
        }
    }

    fn turn(&mut self, _via: Via<port::Num>, _turn: Turn) {}

    /// What the neighbor links have said: up, started over, or gone.
    fn poll_links(&mut self) {
        let polled = self.links().poll();
        for via in polled.up {
            self.link_up(via);
        }
        for via in polled.reset {
            self.link_reset(via);
        }
        for via in polled.lost {
            self.link_lost(via);
        }
        for via in polled.ended {
            self.link_ended(via);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NeighborLink {
    pub(crate) key: LinkKey,
    pub(crate) pid: Pid,
    pub(crate) effective: Option<session::Effective>,
    pub(crate) sending: Sending,
    pub(crate) call: Option<session::Call>,
}

impl<T: Default> Links<T> {
    pub(crate) fn new(owner: Owner, local: station::Id) -> Self {
        Self {
            owner,
            local,
            links: BTreeMap::new(),
            kept: BTreeSet::new(),
            relinks: Timers::default(),
        }
    }

    /// The link to `via`, placed if there is none.  Whether there is
    /// one to send on.
    pub(crate) fn open(
        &mut self,
        via: Via<port::Num>,
        switch: &switch::Handle,
        tries: Option<NonZeroU8>,
    ) -> bool {
        if self.links.get(&via).is_some_and(|link| !link.let_go) {
            return true;
        }
        let Some(local) = switch.identity(self.local, via.port) else {
            warn!(owner = self.owner.name(), port = %via.port, "no port to reach a neighbor on");
            return false;
        };
        let serve = |end| switch::Served::Layer3(self.owner, end);
        match switch.place_trying(via.id, local, tries, serve) {
            Ok(session) => {
                info!(owner = self.owner.name(), neighbor = %via.id, port = %via.port,
                    "placing a link to a neighbor");
                self.links.insert(via, Link::new(self.local, session, false));
                true
            }
            Err(why) => {
                warn!(owner = self.owner.name(), neighbor = %via.id, port = %via.port, ?why,
                    "cannot place a link");
                false
            }
        }
    }

    pub(crate) fn ride(&mut self, via: Via<port::Num>, switch: &switch::Handle) -> bool {
        let key = LinkKey { port: via.port, remote: via.id, local: self.local };
        let Some(session) = switch.ride(&key, self.owner) else {
            return false;
        };
        self.links.insert(via, Link::new(self.local, session, false));
        true
    }

    /// A link the neighbor placed, up already: the owner's end came
    /// with the first frame off it.  A link already known keeps what
    /// it queued and what the protocol keeps of it.
    pub(crate) fn adopt(&mut self, key: LinkKey, session: session::Session) {
        let via = key.far_end();
        match self.links.get_mut(&via) {
            Some(link) => {
                link.local = key.local;
                (link.reader, link.writer) = session.split();
                link.up = true;
                link.quiet_since = None;
                link.let_go = false;
            }
            None => {
                self.links.insert(via, Link::new(key.local, session, true));
            }
        }
    }

    pub(crate) fn listed(&self) -> Vec<NeighborLink> {
        let link = |(via, link): (&Via<port::Num>, &Link<T>)| {
            let figures = link.reader.figures();
            NeighborLink {
                key: LinkKey { port: via.port, remote: via.id, local: link.local },
                pid: self.owner.pid(),
                effective: figures.link,
                sending: figures.sending,
                call: figures.call,
            }
        };
        self.links.iter().map(link).collect()
    }

    pub(crate) fn keep(&mut self, via: Via<port::Num>) {
        self.kept.insert(via);
    }

    pub(crate) fn keep_no_longer(&mut self, via: Via<port::Num>) {
        if self.kept.remove(&via) {
            self.relinks.cancel(via);
            self.heard(via);
        }
    }

    pub(crate) fn is_kept(&self, via: Via<port::Num>) -> bool {
        self.kept.contains(&via)
    }

    pub(crate) fn kept(&self) -> &BTreeSet<Via<port::Num>> {
        &self.kept
    }

    fn relink_at(&mut self, via: Via<port::Num>, at: Instant) {
        if self.is_kept(via) {
            self.relinks.set(via, at);
        }
    }

    pub(crate) fn next_relink(&self) -> Option<Instant> {
        self.relinks.next()
    }

    fn take_relink_due(&mut self, now: Instant) -> Option<Via<port::Num>> {
        self.relinks.take_due(now)
    }

    pub(crate) fn key(&self, via: Via<port::Num>) -> LinkKey {
        let local = self.links.get(&via).map_or(self.local, |link| link.local);
        LinkKey { port: via.port, remote: via.id, local }
    }

    /// Queue `bytes` for the link to `via`; whether there is one.
    pub(crate) fn queue(&mut self, via: Via<port::Num>, bytes: Bytes) -> bool {
        match self.links.get_mut(&via) {
            Some(link) => {
                link.quiet_since = None;
                link.queued.push_back(Queued::Frame(bytes));
                true
            }
            None => false,
        }
    }

    pub(crate) fn turn_in_order(&mut self, via: Via<port::Num>) {
        if let Some(link) = self.links.get_mut(&via)
            && !link.queued.contains(&Queued::Turn)
        {
            link.quiet_since = None;
            link.queued.push_back(Queued::Turn);
        }
    }

    pub(crate) fn turn_first(&mut self, via: Via<port::Num>) {
        if let Some(link) = self.links.get_mut(&via) {
            link.quiet_since = None;
            link.queued.retain(|queued| *queued != Queued::Turn);
            link.queued.push_front(Queued::Turn);
        }
    }

    pub(crate) fn take_turn(&mut self, via: Via<port::Num>) -> Option<Turn> {
        let pid = self.owner.pid();
        let link = self.links.get_mut(&via).filter(|link| link.up)?;
        link.queued.front().filter(|first| **first == Queued::Turn)?;
        let room = link.writer.try_room()?;
        link.queued.pop_front();
        Some(Turn { room, pid })
    }

    pub(crate) fn heard(&mut self, via: Via<port::Num>) {
        if let Some(link) = self.links.get_mut(&via) {
            link.quiet_since = None;
        }
    }

    pub(crate) fn quiet(&mut self, now: Instant) -> Vec<Via<port::Num>> {
        self.links
            .iter_mut()
            .filter(|(_, link)| link.up && !link.let_go && link.queued.is_empty())
            .filter_map(|(via, link)| {
                let since = *link.quiet_since.get_or_insert(now);
                (now.saturating_duration_since(since) >= QUIET).then_some(*via)
            })
            .collect()
    }

    pub(crate) fn let_go(&mut self, via: Via<port::Num>) {
        if let Some(link) = self.links.get_mut(&via) {
            info!(owner = self.owner.name(), neighbor = %via.id, port = %via.port,
                "nothing uses the link to a neighbor");
            link.let_go = link.writer.disconnect().is_ok();
        }
    }

    /// Whether the link to `via` is up: adopted, or placed and heard
    /// to connect.
    pub(crate) fn is_up(&self, via: Via<port::Num>) -> bool {
        self.links.get(&via).is_some_and(|link| link.up)
    }

    pub(crate) fn unit_carried(
        &self,
        via: Via<port::Num>,
        switch: &switch::Handle,
    ) -> Option<usize> {
        let carried = self.carried(via, switch)?;
        Some(carried.unit_in(carried.n1))
    }

    pub(crate) fn own_unit_carried(
        &self,
        via: Via<port::Num>,
        switch: &switch::Handle,
    ) -> Option<usize> {
        let carried = self.carried(via, switch)?;
        Some(carried.unit_in(carried.paclen))
    }

    pub(crate) fn stream_unit_carried(
        &self,
        via: Via<port::Num>,
        switch: &switch::Handle,
    ) -> Option<usize> {
        Some(self.carried(via, switch)?.stream_unit())
    }

    fn carried(&self, via: Via<port::Num>, switch: &switch::Handle) -> Option<Carried> {
        let mac = switch.mac(via.port)?;
        let link = self.links.get(&via);
        if let Some(effective) = link.and_then(Link::effective) {
            let session::Effective { n1, paclen, segments, .. } = effective;
            let stream_size = link.and_then(Link::stream_size).unwrap_or(paclen);
            return Some(Carried { n1, paclen, stream_size, segments });
        }
        let path = mac.path_to(via.id);
        let mode = mac.mode_to(Some(path.first().copied().unwrap_or(via.id)), None);
        let n1 = mac.params_in(mode, path.len()).max_info_len().get();
        Some(Carried {
            n1,
            paclen: mac.paclen_in(mode, path.len()).ceiling().get().min(n1),
            stream_size: mac.starting_size(mode, path.len()).get(),
            segments: mac.neighbor_has(via.id, ax25::wire::Workaround::SegmentUnnegotiated),
        })
    }

    /// How much waits for the link to `via`.
    pub(crate) fn queued(&self, via: Via<port::Num>) -> usize {
        self.links.get(&via).map_or(0, |link| link.queued.len())
    }

    pub(crate) fn unsent(&self, via: Via<port::Num>) -> usize {
        self.links
            .get(&via)
            .map_or(0, |link| link.queued.len() + link.reader.figures().sending.unsent)
    }

    pub(crate) fn may_cut(
        &self,
        via: Via<port::Num>,
        cleared: Option<port::Num>,
        switch: &switch::Handle,
        now: Instant,
    ) -> bool {
        let nothing_waits = self.links.get(&via).is_none_or(|link| {
            link.queued.is_empty()
                && link.writer.waiting() == 0
                && link.reader.figures().sending.unsent == 0
        });
        nothing_waits && (cleared == Some(via.port) || !switch.busy(via.port, now).busy)
    }

    pub(crate) fn have_more_to_send(&self) -> bool {
        self.links.values().any(|link| link.up && !link.queued.is_empty())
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
        while let Some(Queued::Frame(bytes)) =
            link.queued.pop_front_if(|first| matches!(first, Queued::Frame(_)))
        {
            match link.writer.try_send(self.owner.pid(), bytes) {
                Ok(()) => {}
                Err(NotTaken::Full(bytes)) => {
                    link.queued.push_front(Queued::Frame(bytes));
                    return false;
                }
                Err(NotTaken::Gone) => return true,
            }
        }
        false
    }

    pub(crate) fn waiting(&self) -> Vec<Via<port::Num>> {
        self.links
            .iter()
            .filter(|(_, link)| link.up && !link.queued.is_empty())
            .map(|(via, _)| *via)
            .collect()
    }

    /// What the links have said: up, started over, or gone.
    pub(crate) fn poll(&mut self) -> Polled {
        let mut polled = Polled::default();
        for (via, link) in &mut self.links {
            loop {
                match link.reader.try_recv() {
                    Ok(Some(Received::Connected(up))) => {
                        link.up = true;
                        if let session::Established::Ax25(effective) = up {
                            link.came_up_with = Some(effective);
                        }
                        polled.up.push(*via);
                    }
                    Ok(Some(Received::Reset(_))) => {
                        if !polled.up.contains(via) {
                            polled.reset.insert(*via);
                        }
                    }
                    // Neither reaches an owner: data goes by the tap,
                    // and a loss is a session's.
                    Ok(Some(
                        Received::Progress(_)
                        | Received::Data { .. }
                        | Received::Qualified(_)
                        | Received::Interrupt(_)
                        | Received::Lost(_)
                        | Received::Dropped { .. },
                    )) => {}
                    Ok(Some(Received::Closed(_))) | Err(session::Gone) => {
                        let gone = if link.let_go { &mut polled.ended } else { &mut polled.lost };
                        gone.push(*via);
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
        link.writer.abort(None);
        true
    }

    pub(crate) fn leave(&mut self, via: Via<port::Num>) {
        self.links.remove(&via);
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
pub(crate) mod tests;
