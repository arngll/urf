//! ARNGLL frame counters: a frame whose counter a peer has used is a
//! replay, and a station's own counter never repeats (ukza-3fe).
//!
//! A station's counter must not repeat across restarts, so it is
//! reserved ahead in storage: [`Own`] says when a new reservation must
//! be written, and nothing here writes it.
//!
//! Design: [arngll-security](/docs/packetd/design/arngll-security.md)

use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use urf::arngll::HamAddr;

use crate::arngll::beacon::Nonce;

/// How long an ask stands before it is forgotten.
///
/// A peer that has not answered in a minute is not about to, and one
/// ask per address it was heard from would otherwise be kept for
/// every address a holder of the index key cares to send from.
pub const ASK_LIFETIME: Duration = Duration::from_secs(60);

const MOST_ACKNOWLEDGED: usize = 64;

/// A nonce a peer was asked with, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asked {
    nonce: Nonce,
    at: Instant,
}

impl Asked {
    fn stands(&self, now: Instant) -> bool {
        now.duration_since(self.at) < ASK_LIFETIME
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Peer {
    Asked(Asked),
    Known { next: u64, asked: Option<Asked> },
}

impl Peer {
    fn next(&self) -> Option<u64> {
        match self {
            Self::Asked(_) => None,
            Self::Known { next, .. } => Some(*next),
        }
    }

    fn asked(&self) -> Option<&Asked> {
        match self {
            Self::Asked(asked) => Some(asked),
            Self::Known { asked, .. } => asked.as_ref(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotFresh {
    Unknown,
    Used,
    Repeat,
}

/// The next counter each peer may use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peers {
    peers: HashMap<HamAddr, Peer>,
    acknowledged: VecDeque<(HamAddr, u32)>,
}

impl Peers {
    /// Whether a secured frame from `src` with `counter`, whose MIC has
    /// checked, is fresh: not below the next counter `src` may use.
    /// A fresh frame's counter is used up.
    pub fn take(&mut self, src: HamAddr, counter: u32) -> Result<(), NotFresh> {
        let next = self.peers.get(&src).and_then(Peer::next).ok_or(NotFresh::Unknown)?;
        if u64::from(counter) < next {
            let repeat = self.acknowledged.contains(&(src, counter));
            return Err(if repeat { NotFresh::Repeat } else { NotFresh::Used });
        }
        self.learn(src, counter);
        Ok(())
    }

    pub fn acknowledged(&mut self, src: HamAddr, counter: u32) {
        if self.acknowledged.len() == MOST_ACKNOWLEDGED {
            self.acknowledged.pop_front();
        }
        self.acknowledged.push_back((src, counter));
    }

    /// A nonce to ask `peer` for a beacon with, remembered until the
    /// asking ends.
    ///
    /// Asking again before the first is answered gives no nonce, so a
    /// peer whose frames are all refused is asked once, not once a
    /// frame.  An ask nobody answered within [`ASK_LIFETIME`] of `now`
    /// is forgotten, this peer's or any other's.
    pub fn ask(
        &mut self,
        peer: HamAddr,
        nonce: impl FnOnce() -> Nonce,
        now: Instant,
    ) -> Option<Nonce> {
        self.forget_unanswered(now);
        let known = self.peers.get(&peer);
        if known.and_then(Peer::asked).is_some() {
            return None;
        }
        let nonce = nonce();
        let asked = Asked { nonce: nonce.clone(), at: now };
        let peer_now = match known.and_then(Peer::next) {
            Some(next) => Peer::Known { next, asked: Some(asked) },
            None => Peer::Asked(asked),
        };
        self.peers.insert(peer, peer_now);
        Some(nonce)
    }

    fn forget_unanswered(&mut self, now: Instant) {
        self.peers.retain(|_, peer| match peer {
            Peer::Asked(asked) => asked.stands(now),
            Peer::Known { asked, .. } => {
                asked.take_if(|asked| !asked.stands(now));
                true
            }
        });
    }

    pub fn answered(&mut self, src: HamAddr, counter: u32, echoed: &Nonce, now: Instant) -> bool {
        let asked = self.peers.get(&src).and_then(Peer::asked);
        let ours = asked.is_some_and(|ask| ask.stands(now) && ask.nonce == *echoed);
        if ours {
            self.learn(src, counter);
        }
        ours
    }

    /// What a beacon echoing a nonce this station sent says a peer's
    /// counter is: taken as where the peer is, below the table or not,
    /// which is how a station finds a peer again after its counter
    /// goes back.  Nothing else a peer says may set it back, or a
    /// frame replayed would open the frames after it to replay too.
    fn learn(&mut self, src: HamAddr, counter: u32) {
        self.peers.insert(src, Peer::Known { next: u64::from(counter) + 1, asked: None });
    }
}

/// A station's own counter was used to its end: no secured frame may
/// be sent until the key changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exhausted;

/// A station's own frame counter, reserved ahead in storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    next: u32,
    reserved: u32,
}

impl Own {
    /// Resume from `stored`, a counter no frame has used, reserving
    /// `block` ahead: the counter, and the reservation to store before
    /// any frame is sent.
    pub fn resume(stored: u32, block: NonZeroU32) -> (Self, u32) {
        let own = Self { next: stored, reserved: stored.saturating_add(block.get()) };
        let store = own.reserved;
        (own, store)
    }

    /// The counter for the next secured frame, and a reservation to
    /// store before the frame is sent when this counter reaches the
    /// last one reserved.
    pub fn next(&mut self, block: NonZeroU32) -> Result<(u32, Option<u32>), Exhausted> {
        if self.next == u32::MAX {
            return Err(Exhausted);
        }
        let counter = self.next;
        let store = (counter == self.reserved).then(|| {
            self.reserved = self.reserved.saturating_add(block.get());
            self.reserved
        });
        self.next += 1;
        Ok((counter, store))
    }
}

#[cfg(test)]
mod tests;
